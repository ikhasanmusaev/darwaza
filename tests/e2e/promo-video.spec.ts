import { mkdirSync, writeFileSync } from "node:fs";
import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Съёмка короткого ролика: агент предлагает исправление, человек видит команды и
 * подтверждает. **Не тест**, а инструмент, как `screenshots.spec.ts`: в обычный
 * прогон не входит. Запуск:
 *
 *   SHOOT=1 SHOT_DIR=/tmp/promo pnpm exec playwright test promo-video.spec.ts
 *   ffmpeg -f concat -i /tmp/promo/ru/list.txt -t $(cat /tmp/promo/ru/length.txt) \
 *     -vf fps=30,format=yuv420p -c:v libx264 -crf 18 -movflags +faststart darwaza-ru.mp4
 *
 * `-t` нужен: последний кадр записан в списке дважды, и без предела он идёт
 * вдвое дольше.
 *
 * Два вида: `ru` — всё окно, 16:9; `ru-phone` — 4:5, крупный план того же окна,
 * чтобы на телефоне читались команды.
 *
 * Кадры снимаются по одному, а длительность каждого записана в `list.txt`:
 * ролик выходит плавным на любой машине. Окно Darwaza настоящее, сервер и
 * адреса выдуманные (RFC 5737, example.com). Подпись, курсор и карточка
 * разговора с агентом рисуются поверх, в самой программе их нет.
 */
const SHOT_DIR = process.env.SHOT_DIR ?? "/tmp/darwaza-promo";

const APP = { width: 1280, height: 650 };

/** Что видно в кадре: левый верхний угол в окне приложения и увеличение. */
type Camera = { x: number; y: number; zoom: number };

const FORMATS = {
  wide: {
    suffix: "", full: { width: 1280, height: 720 }, appScale: 1.5,
    prompt: "deploy@prod-01", check: "curl -sI https://shop.example.com | head -1",
    terminal: { x: 0, y: 0, zoom: 1 }, plan: { x: 0, y: 0, zoom: 1 }, buttons: { x: 0, y: 0, zoom: 1 },
  },
  phone: {
    suffix: "-phone", full: { width: 720, height: 900 }, appScale: 2.75,
    prompt: "", check: "curl -I https://shop.example.com",
    terminal: { x: 246, y: 0, zoom: 1.75 }, plan: { x: 272, y: 95, zoom: 1.75 }, buttons: { x: 622, y: 95, zoom: 1.75 },
  },
} as const;

const TEXT = {
  ru: {
    down: "Сайт упал",
    ask: "Вы просите своего ИИ-агента разобраться",
    you: "Сайт не открывается. Посмотри, что случилось",
    agentName: "Ваш ИИ-агент",
    reply: "Приложение теперь на порту 8081, а nginx ищет его на 8080. Исправление отправил вам на подтверждение.",
    plan: "Darwaza показывает, что агент хочет изменить",
    decide: "Подтвердить или отклонить — решаете вы",
    intent: "Вернуть сайт: направить nginx на порт 8081 и перезагрузить его",
    up: "Сайт снова работает",
    slogan: "ИИ работает с вашими серверами. Решаете вы.",
    foot: "Открытый код · Linux, Windows, macOS",
  },
  en: {
    down: "The site is down",
    ask: "You ask your AI agent to look into it",
    you: "The site does not open. See what happened",
    agentName: "Your AI agent",
    reply: "The app now listens on port 8081, but nginx looks for it on 8080. I sent you the fix to approve.",
    plan: "Darwaza shows what the agent wants to change",
    decide: "Approve or reject: you decide",
    intent: "Bring the site back: point nginx to port 8081 and reload it",
    up: "The site works again",
    slogan: "AI works with your servers. You decide.",
    foot: "Open source · Linux, Windows, macOS",
  },
  uz: {
    down: "Sayt ishlamay qoldi",
    ask: "AI agentingizdan sababini topishni so‘raysiz",
    you: "Sayt ochilmayapti. Nima bo‘lganini ko‘r",
    agentName: "Sizning AI agentingiz",
    reply: "Ilova endi 8081-portda, nginx esa uni 8080-portdan qidiryapti. Tuzatishni tasdiqlashingiz uchun yubordim.",
    plan: "Darwaza agent nimani o‘zgartirmoqchi ekanini ko‘rsatadi",
    decide: "Tasdiqlash yoki rad etish — qaror sizda",
    intent: "Saytni tiklash: nginx’ni 8081-portga yo‘naltirish va qayta yuklash",
    up: "Sayt yana ishlayapti",
    slogan: "AI serverlaringiz bilan ishlaydi. Qarorni siz qabul qilasiz.",
    foot: "Ochiq kod · Linux, Windows, macOS",
  },
  kk: {
    down: "Сайт істен шықты",
    ask: "ЖИ-агентіңізден себебін табуды сұрайсыз",
    you: "Сайт ашылмай жатыр. Не болғанын қарап шық",
    agentName: "Сіздің ЖИ-агентіңіз",
    reply: "Қолданба енді 8081-портта, ал nginx оны 8080-порттан іздейді. Түзетуді растауыңызға жібердім.",
    plan: "Darwaza агент нені өзгерткісі келетінін көрсетеді",
    decide: "Растау немесе бас тарту: шешім сізде",
    intent: "Сайтты қалпына келтіру: nginx-ті 8081-портқа бағыттап, қайта жүктеу",
    up: "Сайт қайта жұмыс істеп тұр",
    slogan: "ЖИ серверлеріңізбен жұмыс істейді. Шешім сізде.",
    foot: "Ашық код · Linux, Windows, macOS",
  },
  ky: {
    down: "Сайт иштебей калды",
    ask: "ЖИ-агентиңизден себебин табууну сурайсыз",
    you: "Сайт ачылбай жатат. Эмне болгонун карачы",
    agentName: "Сиздин ЖИ-агентиңиз",
    reply: "Колдонмо эми 8081-портто, nginx болсо аны 8080-порттон издеп жатат. Оңдоону ырастооңузга жөнөттүм.",
    plan: "Darwaza агент эмнени өзгөрткөнү жатканын көрсөтөт",
    decide: "Ырастоо же четке кагуу: чечим сизде",
    intent: "Сайтты калыбына келтирүү: nginx’ти 8081-портко багыттап, кайра жүктөө",
    up: "Сайт кайра иштеп жатат",
    slogan: "ЖИ серверлериңиз менен иштейт. Чечим сизде.",
    foot: "Ачык код · Linux, Windows, macOS",
  },
  tr: {
    down: "Site çöktü",
    ask: "Yapay zekâ ajanınızdan sorunu bulmasını istersiniz",
    you: "Site açılmıyor. Ne olduğuna bak",
    agentName: "Yapay zekâ ajanınız",
    reply: "Uygulama artık 8081 portunda, nginx ise onu 8080’de arıyor. Düzeltmeyi onayınıza gönderdim.",
    plan: "Darwaza, ajanın neyi değiştirmek istediğini gösterir",
    decide: "Onayla ya da reddet: karar sizin",
    intent: "Siteyi geri getir: nginx’i 8081 portuna yönlendir ve yeniden yükle",
    up: "Site yeniden çalışıyor",
    slogan: "Yapay zekâ sunucularınızla çalışır. Karar sizin.",
    foot: "Açık kaynak · Linux, Windows, macOS",
  },
} as const;

const G = "\u001b[32m";
const RED = "\u001b[31m";
const R = "\u001b[0m";

const COMPOSER = `<!doctype html><meta charset="utf-8"><style>
  @font-face { font-family: Plex; src: url("/fonts/ibm-plex-sans-variable.ttf"); font-weight: 100 700 }
  * { box-sizing: border-box; margin: 0 }
  body { width: 1280px; height: 720px; overflow: hidden; background: #111518; color: #E8ECEE; font-family: Plex, sans-serif }
  #view { position: absolute; left: 0; top: 0; width: 1280px; height: 650px; overflow: hidden }
  #stage { position: absolute; left: 0; top: 0; width: 1280px; height: 650px; transform-origin: 0 0 }
  #app { display: block; width: 1280px; height: 650px }
  #caption { position: absolute; left: 0; right: 0; bottom: 0; height: 70px; display: flex; align-items: center; justify-content: center;
    border-top: 1px solid #263036; font-size: 29px; font-weight: 600 }
  #cursor { position: absolute; width: 26px; height: 26px; display: none; filter: drop-shadow(0 1px 2px #000a) }
  #chat { position: absolute; right: 48px; bottom: 110px; width: 500px; padding: 20px; border-radius: 14px; background: #1C2327;
    border: 1px solid #37444B; box-shadow: 0 18px 50px #000a; font-size: 20px; line-height: 1.4; display: none }
  #chat b { display: block; font-size: 15px; font-weight: 600; color: #9FB0B8; margin-bottom: 12px }
  #chat p { padding: 10px 14px; border-radius: 10px; margin-top: 10px }
  #you { background: #0F5E57; margin-left: 60px } #reply { background: #29343A; margin-right: 30px }
  #end { position: absolute; inset: 0; background: #111518; display: none; flex-direction: column; align-items: center; justify-content: center; text-align: center }
  #end svg { width: 104px; height: 104px } #end h1 { font-size: 58px; margin-top: 14px; letter-spacing: -.02em }
  #end h2 { font-size: 34px; font-weight: 500; margin-top: 22px } #end p { font-size: 23px; color: #9FB0B8; margin-top: 26px }
  #end strong { color: #2DBEAA; font-size: 30px; margin-top: 16px }
  .phone { width: 720px; height: 900px }
  .phone #view { width: 720px; height: 750px }
  .phone #caption { height: 150px; padding: 0 40px; font-size: 40px; line-height: 1.2; text-align: center; text-wrap: balance }
  .phone #chat { left: 32px; right: 32px; bottom: 182px; width: auto; padding: 26px; font-size: 34px; line-height: 1.32 }
  .phone #chat b { font-size: 25px }
  .phone #chat p { padding: 16px 22px; border-radius: 16px; margin-top: 14px }
  .phone #end { padding: 0 48px }
  .phone #end svg { width: 150px; height: 150px }
  .phone #end h1 { font-size: 84px } .phone #end h2 { font-size: 46px; line-height: 1.25; text-wrap: balance }
  .phone #end strong { font-size: 44px; margin-top: 26px } .phone #end p { font-size: 29px }
</style>
<div id="view"><div id="stage"><img id="app">
<svg id="cursor" viewBox="0 0 24 24"><path d="M4 2l15 11-7 1-4 7z" fill="#fff" stroke="#111" stroke-width="1.4"/></svg></div></div>
<div id="caption"></div>
<div id="chat"><b id="agent"></b><p id="you"></p><p id="reply"></p></div>
<div id="end"><svg viewBox="0 0 48 48" fill="#2DBEAA"><path fill-opacity=".5" d="M6 45V3H33V9H12V45Z"/><path d="M18 45V24L36 15V3H42V45ZM24 39H36V21.71L24 27.71Z"/></svg>
  <h1>Darwaza</h1><h2 id="slogan"></h2><strong>darwaza.uz</strong><p id="foot"></p></div>`;

class Film {
  private n = 0;
  private list: string[] = [];
  private seconds = 0;
  private at = { x: 900, y: 520 };
  private camera: Camera = { x: 0, y: 0, zoom: 1 };
  constructor(private page: Page, private composer: Page, private dir: string) {
    mkdirSync(dir, { recursive: true });
  }

  /** Кадр: снимок окна, поверх него подпись, курсор и карточка. */
  async frame(seconds: number, app = true) {
    if (app) {
      const shot = (await this.page.screenshot({ type: "png" })).toString("base64");
      await this.composer.evaluate(async (data) => {
        const img = document.getElementById("app") as HTMLImageElement;
        img.src = `data:image/png;base64,${data}`;
        await img.decode();
      }, shot);
    }
    const name = `${String(++this.n).padStart(4, "0")}.png`;
    await this.composer.screenshot({ path: `${this.dir}/${name}` });
    this.list.push(`file '${name}'`, `duration ${seconds.toFixed(3)}`);
    this.seconds += seconds;
  }

  async look(camera: Camera) {
    this.camera = camera;
    await this.composer.evaluate(({ x, y, zoom }) => {
      document.getElementById("stage")!.style.transform = `scale(${zoom}) translate(${-x}px, ${-y}px)`;
    }, camera);
  }

  async text(id: string, value: string) {
    await this.composer.evaluate(([i, v]) => { document.getElementById(i)!.textContent = v; }, [id, value]);
  }

  async show(id: string, display: string) {
    await this.composer.evaluate(([i, d]) => { document.getElementById(i)!.style.display = d; }, [id, display]);
  }

  /**
   * Курсор едет плавно, камера — вместе с ним; настоящая мышь тоже, чтобы
   * кнопки отзывались.
   */
  async move(x: number, y: number, to: Camera, frames = 20) {
    const from = { ...this.at };
    const start = this.camera;
    for (let i = 1; i <= frames; i++) {
      const k = i / frames;
      const ease = k * k * (3 - 2 * k);
      this.at = { x: from.x + (x - from.x) * ease, y: from.y + (y - from.y) * ease };
      await this.look({
        x: start.x + (to.x - start.x) * ease,
        y: start.y + (to.y - start.y) * ease,
        zoom: start.zoom + (to.zoom - start.zoom) * ease,
      });
      await this.page.mouse.move(this.at.x, this.at.y);
      await this.composer.evaluate(({ x, y }) => {
        const c = document.getElementById("cursor")!;
        c.style.display = "block";
        c.style.left = `${x - 4}px`;
        c.style.top = `${y - 2}px`;
      }, this.at);
      await this.frame(1 / 30);
    }
  }

  save() {
    // Последний кадр повторён без длительности: так concat не теряет его время.
    const last = this.list[this.list.length - 2];
    writeFileSync(`${this.dir}/list.txt`, `${[...this.list, last].join("\n")}\n`);
    writeFileSync(`${this.dir}/length.txt`, `${this.seconds.toFixed(3)}\n`);
  }
}

async function feed(page: Page, text: string) {
  await emitTauriEvent(page, "session:data", {
    event: "data", sessionId: "shot-1", chunk: Array.from(new TextEncoder().encode(text)),
  });
  await page.waitForTimeout(60);
}

/**
 * Один кадр снимается около секунды, и отсчёт в окне плана за движение курсора
 * убежал бы на полминуты. Пока снимаем, часы страницы стоят; замок кнопки
 * считает по `performance.now()` и этого не замечает.
 */
const stopClock = (page: Page) => page.evaluate(() => {
  const w = window as unknown as { realNow?: () => number };
  w.realNow = Date.now;
  const at = Date.now();
  Date.now = () => at;
});
const startClock = (page: Page) => page.evaluate(() => {
  Date.now = (window as unknown as { realNow: () => number }).realNow;
});

for (const locale of ["ru", "en", "uz", "kk", "ky", "tr"] as const) for (const format of ["wide", "phone"] as const) {
  const f = FORMATS[format];
  test(`promo-${locale}${f.suffix}`, async ({ browser }) => {
    test.setTimeout(20 * 60_000);
    const s = TEXT[locale];
    const context = await browser.newContext({ viewport: APP, deviceScaleFactor: f.appScale, baseURL: test.info().project.use.baseURL });
    const page = await context.newPage();
    await page.addInitScript((l) => localStorage.setItem("locale", l), locale);
    await mockTauriInvoke(page, {
      hosts_list: () => [{
        id: 1, groupId: null, name: "prod-01", hostname: "203.0.113.10", port: 22, username: "deploy", identityId: null,
        authMethod: "publickey", color: null, icon: null, jumpHostId: null, forwardAgent: false, keepAliveInterval: 30,
        description: null, lastConnectedAt: null, createdAt: "2026-10-01T00:00:00Z", updatedAt: "2026-10-01T00:00:00Z",
      }],
      groups_list: () => [], snippets_list: () => [],
      settings_all: () => ({ "terminal.font.size": "17", "app.theme": "dark" }),
      settings_get: (a: any) => (a?.key === "app.theme" ? "dark" : a?.key === "terminal.font.size" ? "17" : null),
      ssh_active_sessions: () => [], ssh_connect: () => ({ sessionId: "shot-1" }),
      ssh_disconnect: () => {}, ssh_send: () => {}, ssh_resize: () => {}, ssh_latency: () => 12,
      master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0, totpEnabled: false, minLength: 12 }),
      recordings_list: () => [], recordings_dir: () => "/rec", recordings_total_size: () => 0,
      agent_plans_pending: () => [], agent_plan_approve: () => true, agent_plan_reject: () => true,
    } as never);
    await page.goto("/hosts");
    await page.getByTestId("host-row").getByTestId("host-connect").click();
    await emitTauriEvent(page, "session:status", { event: "status", sessionId: "shot-1", status: "CONNECTED" });
    await page.waitForTimeout(800);

    const composer = await browser.newPage({ viewport: f.full, deviceScaleFactor: 1.5, baseURL: test.info().project.use.baseURL });
    await composer.goto("/fonts/IBM-Plex-Sans-OFL.txt");
    await composer.setContent(COMPOSER);
    await composer.evaluate((name) => { document.body.className = name; }, format);
    await composer.evaluate(() => document.fonts.load("600 29px Plex"));
    const film = new Film(page, composer, `${SHOT_DIR}/${locale}${f.suffix}`);
    for (const [id, value] of [["agent", s.agentName], ["you", s.you], ["reply", s.reply], ["slogan", s.slogan], ["foot", s.foot]]) {
      await film.text(id, value);
    }

    // 1. Сайт упал: видно по ответу сервера.
    const prompt = f.prompt ? `${G}${f.prompt}${R}:~$ ` : `${G}~${R}$ `;
    await film.look(f.terminal);
    await film.text("caption", s.down);
    await feed(page, prompt);
    await film.frame(0.6);
    for (let i = 0; i < f.check.length; i += 2) {
      await feed(page, f.check.slice(i, i + 2));
      await film.frame(0.05);
    }
    await feed(page, `\r\n${RED}HTTP/2 502${R}\r\n${prompt}`);
    await film.frame(2);

    // 2. Просьба агенту и его ответ.
    await film.text("caption", s.ask);
    await film.show("reply", "none");
    await film.show("chat", "block");
    await film.frame(2.4);
    await film.show("reply", "block");
    await film.frame(4.2);
    await film.show("chat", "none");

    // 3. План: что изменится, построчно.
    await film.text("caption", s.plan);
    await emitTauriEvent(page, "agent://plan", {
      id: "promo-plan", host: "prod-01", hostId: 1, hostAddress: "203.0.113.10", hostUser: "deploy",
      client: "claude-mcp", session: "1a2b-3c4d", expiresAt: Date.now() + 298_000, intent: s.intent,
      steps: [
        {
          kind: "edit", title: "/etc/nginx/conf.d/shop.conf",
          diff: [
            { kind: "context", text: "location / {" },
            { kind: "removed", text: "    proxy_pass http://127.0.0.1:8080;" },
            { kind: "added", text: "    proxy_pass http://127.0.0.1:8081;" },
            { kind: "context", text: "}" },
          ],
        },
        { kind: "check", title: "nginx -t" },
        { kind: "service", title: "systemctl reload nginx" },
      ],
    });
    await expect(page.getByTestId("agent-plan-steps")).toBeVisible();
    // Кнопка принимает ответ не сразу после появления окна — ждём, как человек.
    await page.waitForTimeout(1500);
    await stopClock(page);
    await film.look(f.plan);
    await film.frame(4.4);

    // 4. Решает человек.
    await film.text("caption", s.decide);
    await film.frame(0.8);
    const button = (await page.getByTestId("agent-plan-approve").boundingBox())!;
    await film.move(button.x + button.width / 2, button.y + button.height / 2, f.buttons, 26);
    await film.frame(1.4);
    await startClock(page);
    await page.getByTestId("agent-plan-approve").click();
    await expect(page.getByTestId("agent-plan-steps")).toHaveCount(0);
    await film.look(f.terminal);
    await page.waitForTimeout(400);
    await film.frame(0.5);

    // 5. Выполнено, сайт отвечает.
    await emitTauriEvent(page, "agent://plan_result", {
      planId: "promo-plan", host: "prod-01", status: "completed", reason: null, done: 3, total: 3, unattended: false,
      steps: ["/etc/nginx/conf.d/shop.conf", "nginx -t", "systemctl reload nginx"].map((title) => ({ title, outcome: "done", exitCode: 0 })),
    });
    await expect(page.getByTestId("plan-result-done")).toBeVisible();
    await page.waitForTimeout(400);
    await film.show("cursor", "none");
    await film.frame(1.6);
    await feed(page, f.check);
    await film.frame(0.5);
    await feed(page, `\r\n${G}HTTP/2 200${R}\r\n${prompt}`);
    await film.text("caption", s.up);
    await film.frame(2.6);

    // 6. Конец.
    await film.show("end", "flex");
    await film.frame(3.6, false);
    film.save();
    await composer.close();
    await context.close();
  });
}
