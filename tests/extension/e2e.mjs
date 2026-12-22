// End-to-end test of the browser extension in a REAL Chrome or Edge, against the real `mid`
// binary and a real `mid daemon`:
//
//   extension service worker → chrome.runtime.sendNativeMessage → browser launches `mid`
//   → loopback IPC → daemon → HTTP download → file on disk
//
// No dependencies: the browser is driven over the DevTools protocol on a pipe. Everything
// (browser profile, mid state, downloads) lives in a throwaway temp directory.
//
//   node tests/extension/e2e.mjs            # first browser found
//   BROWSER=/path/to/browser MID_BIN=/path/to/mid node tests/extension/e2e.mjs
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const repo = resolve(import.meta.dirname, "../..");
const EXTENSION_ID = readFileSync(join(repo, "crates/mid-core/src/browser.rs"), "utf8").match(/EXTENSION_ID: &str = "([a-p]{32})"/)[1];
const exe = process.platform === "win32" ? ".exe" : "";
const builtMid = process.env.MID_BIN || join(repo, `target/debug/mid${exe}`);

const BROWSERS = {
  darwin: [
    "/Applications/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
  ],
  linux: ["/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/chromium-browser", "/usr/bin/microsoft-edge"],
  win32: [
    "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
    "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
  ],
};
if (process.platform === "win32") {
  // Windows browsers locate native hosts through the registry, not the profile directory, so
  // this test would have to overwrite the machine's real registration. The Windows side of the
  // bridge is covered by crates/mid-cli/tests/cli_tests.rs instead.
  console.log("SKIP: the real-browser test runs on macOS and Linux");
  process.exit(0);
}
const browserPath = process.env.BROWSER || (BROWSERS[process.platform] || []).find(existsSync);
if (!browserPath) {
  console.log("SKIP: no Chrome/Edge found (set BROWSER=/path/to/browser)");
  process.exit(0);
}
assert.ok(existsSync(builtMid), `mid binary not found at ${builtMid} — run \`cargo build -p mid-cli\` first`);

const work = mkdtempSync(join(tmpdir(), "mid-e2e-"));
// The browser launches the host itself. On macOS a browser may not read ~/Documents, ~/Desktop
// or ~/Downloads, so a binary there hangs at launch behind a permission prompt — run a copy
// from the temp directory, as an installed `mid` would run from outside those folders.
const MID = join(work, `mid${exe}`);
copyFileSync(builtMid, MID);
// The executable browsers launch as the native-messaging host. By default the CLI; set
// HOST_BIN to the desktop app's binary to prove the app itself works as the host.
const HOST = process.env.HOST_BIN ? join(work, `host${exe}`) : MID;
if (process.env.HOST_BIN) copyFileSync(process.env.HOST_BIN, HOST);
const [profile, data, out] = ["profile", "data", "downloads"].map((d) => join(work, d));
const env = { ...process.env, MID_DATA_DIR: data };
const mid = (...args) => execFileSync(MID, args, { env, encoding: "utf8" });
const cleanup = [];

/** Poll until `check()` is truthy. */
async function until(what, check, ms = 15000) {
  for (const end = Date.now() + ms; Date.now() < end; await sleep(100)) {
    const value = await check();
    if (value) return value;
  }
  throw new Error(`timed out waiting for ${what}`);
}

/** Minimal DevTools-protocol client over the browser's --remote-debugging-pipe (NUL-delimited JSON). */
function cdp(browser) {
  const [toBrowser, fromBrowser] = [browser.stdio[3], browser.stdio[4]];
  const pending = new Map();
  let nextId = 1;
  let buffer = "";
  fromBrowser.on("data", (chunk) => {
    buffer += chunk;
    for (let end; (end = buffer.indexOf("\0")) >= 0; buffer = buffer.slice(end + 1)) {
      const message = JSON.parse(buffer.slice(0, end));
      const waiter = pending.get(message.id);
      if (!waiter) continue; // an event; this test only uses request/response
      pending.delete(message.id);
      message.error ? waiter.reject(new Error(`${waiter.method}: ${message.error.message}`)) : waiter.resolve(message.result);
    }
  });
  return (method, params = {}, sessionId, ms = 30_000) =>
    new Promise((resolve, reject) => {
      const id = nextId++;
      pending.set(id, { resolve, reject, method });
      toBrowser.write(JSON.stringify({ id, method, params, sessionId }) + "\0");
      // A browser that never answers must fail the test, not hang it.
      const what = params.expression ? `${method} (${params.expression.slice(0, 70)})` : method;
      setTimeout(() => pending.delete(id) && reject(new Error(`${what}: no answer in ${ms / 1000}s`)), ms).unref();
    });
}

try {
  // 1. A file server: an attachment to download.
  const payload = Buffer.alloc(200_000, "mid-e2e-");
  const clip = Buffer.alloc(900_000, "not-really-video-");
  const server = createServer((req, res) => {
    if (req.url.startsWith("/files/")) {
      res.writeHead(200, { "Content-Type": "application/octet-stream", "Content-Disposition": "attachment", "Content-Length": payload.length });
      res.end(payload);
    } else if (req.url.startsWith("/media/clip.mp4")) {
      // A "video" big enough to count as real media; range requests answered like a CDN does.
      const range = /bytes=(\d+)-(\d*)/.exec(req.headers.range || "");
      const start = range ? Number(range[1]) : 0;
      const end = range && range[2] ? Number(range[2]) : clip.length - 1;
      res.writeHead(range ? 206 : 200, {
        "Content-Type": "video/mp4", "Accept-Ranges": "bytes", "Content-Length": end - start + 1,
        ...(range ? { "Content-Range": `bytes ${start}-${end}/${clip.length}` } : {}),
      });
      res.end(clip.subarray(start, end + 1));
    } else if (req.url.startsWith("/watch")) {
      res.writeHead(200, { "Content-Type": "text/html" }).end(
        // The file is fetched, not played: detection works on response headers, and handing a
        // browser's media decoder bytes that are not really video makes some builds hang.
        `<title>mid e2e</title><p>A page with a player.</p><video id="v" style="width:640px;height:360px"></video>`);
    } else {
      res.writeHead(200, { "Content-Type": "text/html" }).end("<title>mid e2e</title>");
    }
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  cleanup.push(() => server.close());
  const base = `http://127.0.0.1:${server.address().port}`;

  // 2. mid: a background daemon downloading into our temp folder.
  mkdirSync(join(data, "mid"), { recursive: true });
  writeFileSync(join(data, "mid/store.json"), JSON.stringify({
    version: 1, downloads: [], queues: [],
    settings: { max_concurrent: 4, default_connections: 4, speed_limit: 0, retries: 0, download_dir: out,
      client: { user_agent: null, referrer: null, cookies: null, proxy: null, headers: [], auth: null } },
  }));
  console.log(mid("daemon", "--detach").trim());
  cleanup.push(() => { try { execFileSync(MID, ["shutdown"], { env, stdio: "ignore" }); } catch {} });

  // 3. Register mid as the native-messaging host for this throwaway browser profile (what
  //    `mid browser install` does for the user's real profiles).
  mkdirSync(join(profile, "NativeMessagingHosts"), { recursive: true });
  writeFileSync(join(profile, "NativeMessagingHosts/ai.bsa.mid.json"), JSON.stringify({
    name: "ai.bsa.mid", description: "mid", path: HOST, type: "stdio", allowed_origins: [`chrome-extension://${EXTENSION_ID}/`],
  }));

  // Browser downloads go to a folder of ours through ordinary profile preferences, so they
  // take the same path (and fire the same extension events) as a user's downloads.
  const browserDownloads = join(work, "browser-downloads");
  mkdirSync(join(profile, "Default"), { recursive: true });
  writeFileSync(join(profile, "Default/Preferences"), JSON.stringify({
    download: { default_directory: browserDownloads, prompt_for_download: false },
  }));

  // 4. The real browser, headless, with the unpacked extension.
  const browser = spawn(browserPath, [
    `--user-data-dir=${profile}`, "--headless=new", "--remote-debugging-pipe", "--enable-unsafe-extension-debugging",
    "--no-first-run", "--no-default-browser-check", "--disable-gpu",
    ...(process.env.CI ? ["--no-sandbox"] : []),
  ], { env, stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"] });
  cleanup.push(() => browser.kill());
  const send = cdp(browser);
  // A cold browser start can take well over 20 seconds; everything after it is quick.
  const { product } = await send("Browser.getVersion", {}, undefined, 120_000);
  console.log(`browser: ${product}`);

  const { id } = await send("Extensions.loadUnpacked", { path: join(repo, "extension") });
  assert.equal(id, EXTENSION_ID, "the manifest key must give the id that `mid browser install` allows");

  // 5. Attach to the extension's service worker.
  const worker = await until("the extension service worker", async () => {
    const { targetInfos } = await send("Target.getTargets");
    return targetInfos.find((t) => t.type === "service_worker" && t.url.startsWith(`chrome-extension://${id}/`));
  });
  const { sessionId } = await send("Target.attachToTarget", { targetId: worker.targetId, flatten: true });
  // Generous timeout: a cold browser profile can take tens of seconds to answer (see below).
  const inWorker = async (expression) => {
    const { result, exceptionDetails } = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true }, sessionId, 180_000);
    assert.equal(exceptionDetails, undefined, exceptionDetails?.exception?.description);
    return result.value;
  };

  // The target appears before the worker script has finished evaluating.
  await until("the service worker script to load", () => inWorker(`typeof sendToMid === "function"`));

  // 6. "Download with mid": the extension hands a URL to mid, and mid downloads it.
  assert.deepEqual(await inWorker(`sendToMid({ url: "${base}/files/menu.bin", referrer: "${base}/" })`), { ok: true });
  await until("mid to download menu.bin", () => existsSync(join(out, "menu.bin")));
  assert.ok(readFileSync(join(out, "menu.bin")).equals(payload), "menu.bin is byte-exact");
  console.log("ok  capture → mid downloaded the file byte-exact");

  // 7. A URL mid cannot fetch is refused inside the extension.
  assert.equal((await inWorker(`sendToMid({ url: "blob:${base}/1" })`)).ok, false);

  // 7b. Smart downloads, on by default: an archive the browser starts downloading moves to
  //     mid by itself; a small text file is not worth it and stays in the browser.
  await send("Target.createTarget", { url: `${base}/files/pack.zip` });
  await until("mid to take over pack.zip", () => existsSync(join(out, "pack.zip")));
  assert.ok(readFileSync(join(out, "pack.zip")).equals(payload), "pack.zip is byte-exact");
  await send("Target.createTarget", { url: `${base}/files/note.txt` });
  await until("the browser to keep note.txt", () => existsSync(join(browserDownloads, "note.txt")));
  assert.ok(!existsSync(join(out, "note.txt")), "a small text file is left to the browser");
  console.log("ok  smart downloads → the archive moved to mid, the small file stayed in the browser");

  // 7c. "Always take .psd" in the popup: from the next download on, mid takes that type too.
  await send("Target.createTarget", { url: `${base}/files/first.psd` });
  await until("the browser to keep first.psd", () => existsSync(join(browserDownloads, "first.psd")));
  assert.deepEqual(await inWorker(`askMid({ type: "take_type", ext: "psd" })`), { ok: true });
  await send("Target.createTarget", { url: `${base}/files/second.psd` });
  await until("mid to take over second.psd", () => existsSync(join(out, "second.psd")));
  assert.ok(!existsSync(join(out, "first.psd")) && !existsSync(join(browserDownloads, "second.psd")));
  console.log("ok  a file type added from the popup → mid takes the next one");

  // 8. "Move every download": a file Smart downloads would skip is taken over too.
  await inWorker(`chrome.storage.sync.set({ intercept: true })`);
  await send("Target.createTarget", { url: `${base}/files/auto.bin` });
  await until("mid to download auto.bin", () => existsSync(join(out, "auto.bin")));
  assert.ok(readFileSync(join(out, "auto.bin")).equals(payload), "auto.bin is byte-exact");
  await until("the browser's own download to be cancelled and erased",
    async () => (await inWorker(`chrome.downloads.search({}).then((items) => items.filter((i) => i.finalUrl.endsWith("/auto.bin")).length)`)) === 0);
  assert.ok(!existsSync(join(browserDownloads, "auto.bin")), "the browser must not keep its own copy");
  console.log("ok  interception → mid took the download over, the browser's copy was cancelled");

  // 8b. Detection: a page with a <video> — the worker lists the file for that tab, the
  //     on-page button is injected, and the detected item downloads through mid.
  const { targetId } = await send("Target.createTarget", { url: `${base}/watch` });
  const page = (await send("Target.attachToTarget", { targetId, flatten: true })).sessionId;
  // The first time a fresh browser profile draws text in a given font, the page can stall for
  // tens of seconds (measured: ~30 s in Edge on macOS, once for the page's font and once for
  // the button's). Page calls therefore get a long timeout; this is font loading, not mid.
  const inPage = async (expression) =>
    (await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true }, page, 180_000)).result.value;
  await inPage(`document.body.offsetHeight`);
  const found = await until("the worker to detect the video", async () => {
    // The page loads the media (again on each try, so a worker that was asleep and had to be
    // woken by the request is covered too).
    await inPage(`fetch("/media/clip.mp4").then((r) => r.status)`);
    const tabs = await inWorker(`chrome.tabs.query({}).then((tabs) => tabs.filter((t) => (t.url || "").endsWith("/watch")).map((t) => t.id))`);
    if (!tabs.length) return null;
    const state = await inWorker(`loadTab(${tabs[0]})`);
    return state.items.length ? { tab: tabs[0], state } : null;
  }, 60_000);
  assert.deepEqual(found.state.items.map((item) => [item.kind, item.name, item.bytes]), [["video", "clip.mp4", clip.length]]);
  assert.equal(await inWorker(`chrome.action.getBadgeText({ tabId: ${found.tab} })`), "1");
  // Hovering the player brings up the button (the content script runs in the page).
  await inPage(`document.getElementById("v").dispatchEvent(new MouseEvent("mouseover", { bubbles: true }))`);
  await until("the on-page button", () => inPage(`getComputedStyle(document.getElementById("mid-download-host") || document.body).display === "block"`), 200_000);
  assert.deepEqual(await inWorker(`sendToMid({ url: ${JSON.stringify(found.state.items[0].url)}, referrer: "${base}/watch" })`), { ok: true });
  await until("mid to download clip.mp4", () => existsSync(join(out, "clip.mp4")));
  assert.ok(readFileSync(join(out, "clip.mp4")).equals(clip), "clip.mp4 is byte-exact");
  console.log("ok  detection → video listed for its tab, on-page button shown, downloaded byte-exact");

  // 9. With mid stopped, handing it a download starts it (the native-messaging bridge launches
  //    `mid daemon`) and the file arrives. If mid cannot be started, the bridge answers "mid is
  //    not running" and the browser keeps its download (Rust: bridge_reply_when_host_never_comes_up).
  mid("shutdown");
  await until("the daemon to exit", () => !existsSync(join(data, "mid/ipc.json")));
  assert.deepEqual(await inWorker(`sendToMid({ url: "${base}/files/later.bin" })`), { ok: true });
  await until("the started mid to download later.bin", () => existsSync(join(out, "later.bin")));
  assert.ok(readFileSync(join(out, "later.bin")).equals(payload), "later.bin is byte-exact");
  console.log("ok  mid stopped → a capture starts it, and the file arrives byte-exact");

  console.log(`PASS  extension e2e (${product})`);
} finally {
  for (const undo of cleanup.reverse()) undo();
  await sleep(300);
  rmSync(work, { recursive: true, force: true, maxRetries: 5 });
}
