// Dictation (test/dictation.fixture.tsx) against a fake bridge, without any
// network, SSH endpoint or OpenAI. Chromium records from its fake
// microphone; WebKit checks the states that need no microphone.
// 1. Without a key file, or with one open to others, no microphone is
//    shown and Settings → Dictation says why.
// 2. The microphone is asked for only on a click; recording shows a red
//    dot and the elapsed time, and the other terminal's button is busy.
// 3. A second click uploads the clip (`kelpmux-dictation.webm`, WebM),
//    transcribes it with `dictation_transcribe` and `dictation_result`
//    polls, and pastes one line into the terminal it started in; the
//    microphone's tracks stop.
// 4. Escape cancels a recording: nothing is uploaded, sent or pasted, and
//    the microphone stops. The key bar's microphone works too.
// 5. A failed transcription and a refused microphone show an error toast.
// DICTATION_SCREENSHOTS=DIR saves screenshots of each state there.
import { build } from "vite";
import { chromium, webkit } from "playwright";
import { mkdirSync, readFileSync } from "node:fs";
import assert from "node:assert/strict";

const out =
  process.env.DICTATION_FIXTURE_OUTPUT || "/tmp/kelpmux-dictation-fixture";
const shots = process.env.DICTATION_SCREENSHOTS;
if (shots) mkdirSync(shots, { recursive: true });
await build({
  define: { "process.env.NODE_ENV": JSON.stringify("production") },
  configFile: false,
  logLevel: "warn",
  root: new URL("..", import.meta.url).pathname,
  build: {
    outDir: out,
    emptyOutDir: true,
    lib: {
      entry: new URL("./dictation.fixture.tsx", import.meta.url).pathname,
      name: "DictationFixture",
      formats: ["iife"],
      cssFileName: "dictation-fixture",
      fileName: () => "fixture.js",
    },
    minify: false,
  },
});
const origin = "https://terminal.test";
async function open(browser, search = "", microphone = true) {
  const context = await browser.newContext({
    viewport: { width: 900, height: 800 },
  });
  if (microphone && browser.browserType().name() === "chromium")
    await context.grantPermissions(["microphone"], { origin });
  await context.route(`${origin}/**`, (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/")
      return route.fulfill({
        contentType: "text/html; charset=utf-8",
        body: '<html><head><meta charset="utf-8"><link rel="stylesheet" href="/dictation-fixture.css"></head><body><div id="root"></div><script src="/fixture.js"></script></body></html>',
      });
    if (path.endsWith(".css"))
      return route.fulfill({
        contentType: "text/css; charset=utf-8",
        body: readFileSync(`${out}/dictation-fixture.css`),
      });
    if (path === "/fixture.js")
      return route.fulfill({
        contentType: "text/javascript; charset=utf-8",
        body: readFileSync(`${out}/fixture.js`),
      });
    return route.abort();
  });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await page.goto(`${origin}/${search}`);
  await page.waitForFunction(() => window.fixtureReady === true);
  // The status arrives from the fake bridge.
  await page.waitForFunction(() =>
    window.calls.some(([method]) => method === "dictation_status"),
  );
  return { context, page, errors };
}
const shot = async (page, name, engine) => {
  if (shots && engine === "chromium")
    await page.screenshot({ path: `${shots}/${name}.png`, fullPage: true });
};
const mic = (page, pane) =>
  page.locator(`[data-pane="${pane}"] .dictation-btn`);
const methods = (page) =>
  page.evaluate(() => window.calls.map(([method]) => method));
const toastText = (page) =>
  page.locator(".toast").first().innerText({ timeout: 5000 });

for (const [engine, launcher, options] of [
  [
    "chromium",
    chromium,
    {
      args: [
        "--use-fake-ui-for-media-stream",
        "--use-fake-device-for-media-stream",
      ],
    },
  ],
  ["webkit", webkit, {}],
]) {
  const browser = await launcher.launch(options);
  try {
    // 1. Off, then a key file open to others: no microphone, the reason.
    {
      const { context, page, errors } = await open(browser, "?status=off");
      const reason = page.locator("[data-dictation-reason]");
      await reason.waitFor();
      assert.match(await reason.innerText(), /^Off\. .*openai_key_file/s);
      assert.equal(await page.locator(".dictation-btn").count(), 0);
      assert.match(
        await page.locator("[data-settings]").innerText(),
        /your voice leaves the\s+server for OpenAI/,
      );
      await shot(page, "1-off", engine);
      await context.close();
      assert.deepEqual(errors, []);
    }
    {
      const { context, page, errors } = await open(browser, "?status=bad");
      const reason = page.locator("[data-dictation-reason]");
      await reason.waitFor();
      assert.equal(await reason.getAttribute("role"), "alert");
      assert.match(await reason.innerText(), /mode 0644.*chmod 600/s);
      assert.equal(await page.locator(".dictation-btn").count(), 0);
      assert.match(
        await page.locator("[data-settings]").innerText(),
        /openai-key/,
      );
      await shot(page, "2-bad-key-file", engine);
      await context.close();
      assert.deepEqual(errors, []);
    }
    {
      // A key command: available, and Settings shows the command.
      const { context, page, errors } = await open(browser, "?status=command");
      const key = page.locator("[data-dictation-key]");
      await key.waitFor();
      assert.equal(
        await key.innerText(),
        `/usr/local/bin/sops --decrypt --extract '["api_key"]' /home/you/.config/kelpmux/openai-key.enc.yaml`,
      );
      assert.match(
        await page.locator("[data-settings]").innerText(),
        /Key command/,
      );
      if (engine === "chromium") {
        // WebKit's build may not record, which hides the microphone.
        await mic(page, 1).waitFor();
        assert.equal(await page.locator("[data-dictation-reason]").count(), 0);
      }
      assert.equal(await page.evaluate(() => window.micRequests), 0);
      // The language: Automatic, English and French first; choosing one
      // saves it with config_set, and the status then names it.
      const language = page.locator('select[data-config-key="dictation.language"]');
      assert.equal(await language.inputValue(), "");
      assert.deepEqual(
        (await language.locator("option").allInnerTexts()).slice(0, 3),
        ["Automatic", "English (en)", "French (fr)"],
      );
      const statusCalls = () =>
        page.evaluate(
          () =>
            window.calls.filter(([method]) => method === "dictation_status")
              .length,
        );
      const asked = await statusCalls();
      await language.selectOption("fr");
      await page.locator("[data-dictation-saved]").waitFor();
      assert.equal(await language.inputValue(), "fr");
      assert.deepEqual(
        (await page.evaluate(() => window.calls)).filter(
          ([method]) => method === "config_set",
        ),
        [["config_set", { changes: { "dictation.language": "fr" } }]],
      );
      // The status asked for after the save names the new language.
      await page.waitForFunction(
        (asked) =>
          window.calls.filter(([method]) => method === "dictation_status")
            .length > asked,
        asked,
      );
      await page.waitForTimeout(100);
      assert.equal(await language.inputValue(), "fr");
      const model = page.locator('select[data-config-key="dictation.model"]');
      assert.equal(await model.inputValue(), "gpt-4o-transcribe");
      await model.selectOption("gpt-4o-mini-transcribe");
      await page.waitForFunction(
        () =>
          window.calls.filter(([method]) => method === "config_set").length ===
          2,
      );
      await page.locator("[data-dictation-saved]").waitFor();
      assert.equal(await model.inputValue(), "gpt-4o-mini-transcribe");
      await shot(page, "2-key-command", engine);
      await context.close();
      assert.deepEqual(errors, []);
    }
    if (engine !== "chromium") {
      // WebKit: the microphone shows when available; recording itself
      // needs Chromium's fake microphone.
      const { context, page, errors } = await open(browser, "", false);
      const records = await page.evaluate(
        () =>
          typeof MediaRecorder === "function" &&
          typeof navigator.mediaDevices?.getUserMedia === "function",
      );
      if (records) {
        await mic(page, 1).waitFor();
        assert.equal(
          await mic(page, 1).getAttribute("data-dictation"),
          "idle",
        );
      } else {
        // This build cannot record: no microphone, and Settings says why.
        const reason = page.locator("[data-dictation-reason]");
        await reason.waitFor();
        assert.match(await reason.innerText(), /cannot record audio/);
        assert.equal(await page.locator(".dictation-btn").count(), 0);
      }
      assert.equal(await page.evaluate(() => window.micRequests), 0);
      await context.close();
      assert.deepEqual(errors, []);
      console.log(`dictation: ${engine} ok`);
      continue;
    }

    // 2. Recording, after a click only.
    const { context, page, errors } = await open(browser);
    await mic(page, 2).waitFor();
    assert.equal(await page.evaluate(() => window.micRequests), 0);
    assert.equal(
      await mic(page, 2).getAttribute("aria-label"),
      "Dictate into codex",
    );
    await shot(page, "3-available", engine);
    await mic(page, 2).click();
    await page.waitForSelector('[data-pane="2"] [data-dictation="recording"]');
    assert.equal(await page.evaluate(() => window.micRequests), 1);
    assert.equal(await page.evaluate(() => window.liveTracks()), 1);
    assert.equal(await page.locator('[data-pane="2"] .dictation-dot').count(), 1);
    assert.equal(await mic(page, 1).isDisabled(), true);
    await page.waitForFunction(
      () =>
        document.querySelector('[data-pane="2"] .dictation-time')
          ?.textContent === "0:01",
    );
    // `● 0:01 🎤` inside a red outline: the microphone stays, the time
    // sits before it.
    const recording = await page.evaluate(() => {
      const button = document.querySelector('[data-pane="2"] .dictation-btn');
      const box = (selector) =>
        button.querySelector(selector).getBoundingClientRect();
      const style = getComputedStyle(button);
      return {
        dot: box(".dictation-dot").left,
        time: box(".dictation-time").left,
        mic: box(".dictation-mic").left,
        border: style.borderTopColor,
        red: getComputedStyle(button.querySelector(".dictation-dot"))
          .backgroundColor,
        width: button.getBoundingClientRect().width,
      };
    });
    assert.ok(
      recording.dot < recording.time && recording.time < recording.mic,
      JSON.stringify(recording),
    );
    assert.equal(recording.border, recording.red);
    await shot(page, "4-recording", engine);

    // 3. Stop: upload, transcribe, paste one line into terminal 2.
    await mic(page, 2).click();
    await page.waitForSelector(
      '[data-pane="2"] [data-dictation="transcribing"]',
    );
    assert.equal(await page.evaluate(() => window.liveTracks()), 0);
    // Transcribing keeps the microphone, the length and the button's
    // width: the header does not move.
    const transcribing = await page.evaluate(() => {
      const button = document.querySelector('[data-pane="2"] .dictation-btn');
      return {
        mic: button.querySelectorAll(".dictation-mic").length,
        spinner: button.querySelectorAll(".dictation-lead .spin").length,
        time: button.querySelector(".dictation-time")?.textContent,
        width: button.getBoundingClientRect().width,
      };
    });
    assert.equal(transcribing.mic, 1);
    assert.equal(transcribing.spinner, 1);
    assert.match(transcribing.time, /^0:\d\d$/);
    assert.ok(
      Math.abs(transcribing.width - recording.width) < 0.5,
      `${transcribing.width} vs ${recording.width}`,
    );
    await shot(page, "5-transcribing", engine);
    await page.waitForFunction(() => window.pasted.length === 1);
    assert.deepEqual(await page.evaluate(() => window.pasted), [
      [2, "git status please"],
    ]);
    const [clip] = await page.evaluate(() => window.uploads);
    assert.equal(clip.name, "kelpmux-dictation.webm");
    assert.ok(clip.size > 100, `a real recording: ${clip.size} bytes`);
    // WebM's EBML signature.
    assert.deepEqual(clip.head, [0x1a, 0x45, 0xdf, 0xa3]);
    const calls = await page.evaluate(() => window.calls);
    const transcribe = calls.find(([method]) => method === "dictation_transcribe");
    assert.equal(
      transcribe[1].path,
      "/home/joan/.cache/kelpserver/uploads/batch-1/kelpmux-dictation.webm",
    );
    assert.equal(
      calls.filter(([method]) => method === "dictation_result").length,
      3,
    );
    assert.equal(await mic(page, 2).getAttribute("data-dictation"), "idle");
    assert.match(await toastText(page), /Dictated into terminal 2/);
    await shot(page, "6-pasted", engine);

    // 4. Escape cancels; the key bar's microphone records for its pane.
    const before = (await methods(page)).length;
    await page.locator(".key-bar-dictation").click();
    await page.waitForSelector('.key-bar [data-dictation="recording"]');
    assert.equal(await mic(page, 1).getAttribute("data-dictation"), "recording");
    await shot(page, "7-key-bar-recording", engine);
    await page.waitForTimeout(500);
    await page.keyboard.press("Escape");
    await page.waitForSelector('.key-bar [data-dictation="idle"]');
    assert.equal(await page.evaluate(() => window.liveTracks()), 0);
    await page.waitForTimeout(300);
    assert.equal((await page.evaluate(() => window.uploads)).length, 1);
    assert.deepEqual((await methods(page)).slice(before), []);
    assert.equal((await page.evaluate(() => window.pasted)).length, 1);
    await context.close();
    assert.deepEqual(errors, []);

    // 5. A failed transcription, then a refused microphone.
    {
      const { context, page, errors } = await open(browser, "?fail=1");
      await mic(page, 1).click();
      await page.waitForSelector('[data-pane="1"] [data-dictation="recording"]');
      await page.waitForTimeout(300);
      await mic(page, 1).click();
      await page.waitForSelector(".toast-error");
      assert.match(
        await page.locator(".toast-error").innerText(),
        /Dictation failed: OpenAI refused the API key \(HTTP 401\)/,
      );
      assert.deepEqual(await page.evaluate(() => window.pasted), []);
      assert.equal(await mic(page, 1).getAttribute("data-dictation"), "idle");
      await shot(page, "8-failed", engine);
      await context.close();
      assert.deepEqual(errors, []);
    }
    {
      const { context, page, errors } = await open(browser, "?deny=1");
      await mic(page, 1).click();
      await page.waitForSelector(".toast-error");
      assert.match(
        await page.locator(".toast-error").innerText(),
        /Microphone access was refused/,
      );
      assert.equal(await mic(page, 1).getAttribute("data-dictation"), "idle");
      assert.equal(
        (await methods(page)).filter((m) => m !== "dictation_status").length,
        0,
      );
      await context.close();
      assert.deepEqual(errors, []);
    }
    if (shots) {
      const light = await open(browser, "?mode=light&status=bad");
      await shot(light.page, "9-light", engine);
      await light.context.close();
    }
  } finally {
    await browser.close();
  }
  console.log(`dictation: ${engine} ok`);
}
