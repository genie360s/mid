// Unit tests for the browser extension, run with `node --test` (no dependencies): the service
// worker and options page are executed against a recording mock of the `chrome` API.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

const root = new URL("../../", import.meta.url);
const read = (path) => readFileSync(new URL(path, root), "utf8");
const manifest = JSON.parse(read("extension/manifest.json"));

/** An event object that records its listeners, like chrome.*.onX. */
const event = () => {
  const listeners = [];
  return { addListener: (fn) => listeners.push(fn), fire: (...args) => listeners.map((fn) => fn(...args)) };
};

/**
 * Load background.js into a fresh context. `host` decides how the native host answers:
 * a reply object, or `{ lastError: "..." }` for a host that could not be reached.
 */
function loadWorker({ host = { type: "ok", message: "queued #1" }, settings = {}, syncBroken = false, browserDownloads = [], siteCookies = {}, nav = { userAgent: "TestBrowser/9" } } = {}) {
  const log = { native: [], menus: [], cancelled: [], erased: [], badge: [], title: [], tabBadge: {}, removed: [], context: [] };
  const session = {}; // chrome.storage.session
  const chrome = {
    runtime: {
      lastError: undefined,
      onInstalled: event(),
      onStartup: event(),
      onMessage: event(),
      sendNativeMessage(name, message, callback) {
        // Copy into this realm: objects made inside the vm context have foreign prototypes.
        // Every capture carries the browser's identity and cookies; they are recorded apart so
        // the other tests can state just the fields they are about.
        const { user_agent, cookies, ...rest } = JSON.parse(JSON.stringify(message));
        log.context.push(JSON.parse(JSON.stringify({ user_agent, cookies })));
        log.native.push({ name, message: rest });
        // Chrome sets lastError only for the duration of the callback.
        chrome.runtime.lastError = host.lastError ? { message: host.lastError } : undefined;
        callback(host.lastError ? undefined : host);
        chrome.runtime.lastError = undefined;
      },
    },
    contextMenus: {
      onClicked: event(),
      removeAll: (done) => done(),
      create: (menu) => log.menus.push(JSON.parse(JSON.stringify(menu))),
    },
    action: {
      // A badge set for one tab is that tab's media count; without a tab it is the ok/! flash.
      setBadgeText: ({ text, tabId }) => (tabId === undefined ? log.badge.push(text) : (log.tabBadge[tabId] = text)),
      setBadgeBackgroundColor() {},
      setTitle: ({ title }) => log.title.push(title),
    },
    downloads: {
      onDeterminingFilename: event(),
      search: async ({ id }) => browserDownloads.filter((item) => item.id === id),
      cancel: (id, done) => (log.cancelled.push(id), done()),
      removeFile: (id, done) => (log.removed.push(id), done()),
      erase: ({ id }) => log.erased.push(id),
    },
    storage: {
      // Stored settings override the extension's own defaults, as in the browser.
      // A broken settings database answers with nothing (Chrome's "IO error … LOCK").
      sync: { get: (defaults, done) => done(syncBroken ? undefined : { ...defaults, ...settings }) },
      session: {
        get: async (key) => (key in session ? { [key]: JSON.parse(session[key]) } : {}),
        set: async (entries) => Object.entries(entries).forEach(([k, v]) => (session[k] = JSON.stringify(v))),
        remove: async (key) => delete session[key],
      },
    },
    cookies: { getAll: async ({ url }) => (siteCookies[new URL(url).hostname] || []) },
    webRequest: { onHeadersReceived: event() },
    tabs: { onRemoved: event() },
  };
  const context = vm.createContext({ chrome, console: { warn() {}, log() {} }, setTimeout: () => 0, URL, navigator: nav });
  vm.runInContext(read("extension/background.js"), context, { filename: "background.js" });
  /** Evaluate an expression inside the worker (its top-level functions are in scope). */
  const run = (code) => vm.runInContext(code, context);
  /** A response the page loaded, as webRequest reports it. */
  const respond = (tabId, url, headers = {}, type = "media") =>
    chrome.webRequest.onHeadersReceived.fire({
      tabId, url, type, responseHeaders: Object.entries(headers).map(([name, value]) => ({ name, value })),
    });
  /** Ask the worker something the way the popup and content script do. */
  const ask = (message, sender = {}) =>
    new Promise((resolve) => chrome.runtime.onMessage.fire(message, sender, (reply) => resolve(JSON.parse(JSON.stringify(reply)))));
  return { chrome, log, run, respond, ask };
}

/** Let the promise chains behind a fired event settle. */
const settle = async () => {
  for (let i = 0; i < 5; i++) await new Promise((resolve) => setImmediate(resolve));
};

test("manifest is a valid MV3 manifest for Chrome and Edge", () => {
  assert.equal(manifest.manifest_version, 3);
  assert.deepEqual([...manifest.permissions].sort(), ["contextMenus", "cookies", "downloads", "nativeMessaging", "storage", "webRequest"]);
  // Seeing media on any page needs access to every page; nothing narrower can detect it.
  assert.deepEqual(manifest.host_permissions, ["<all_urls>"]);
  const scripts = manifest.content_scripts.flatMap((entry) => entry.js);
  for (const file of [manifest.background.service_worker, manifest.options_ui.page, "options.js", manifest.action.default_popup, "popup.js", ...scripts, ...Object.values(manifest.icons), ...Object.values(manifest.action.default_icon)]) {
    assert.ok(existsSync(new URL(`extension/${file}`, root)), `${file} is missing`);
  }
  assert.match(read("extension/options.html"), /<script src="options\.js"><\/script>/);
  for (const page of ["options.html", "popup.html"]) {
    assert.doesNotMatch(read(`extension/${page}`), /<script>(?!<)/, "MV3 forbids inline scripts");
  }
});

test("extension id, host name and version agree with the mid binary", () => {
  // Chrome derives the id from the manifest key: sha256(DER public key), first 16 bytes, hex → a-p.
  const digest = createHash("sha256").update(Buffer.from(manifest.key, "base64")).digest("hex");
  const id = [...digest.slice(0, 32)].map((c) => String.fromCharCode(97 + parseInt(c, 16))).join("");
  const setup = read("crates/mid-core/src/browser.rs");
  assert.equal(setup.match(/EXTENSION_ID: &str = "([a-p]{32})"/)[1], id, "browser.rs allows a different extension id");
  const host = read("extension/background.js").match(/const HOST = "([^"]+)"/)[1];
  assert.equal(setup.match(/HOST_NAME: &str = "([^"]+)"/)[1], host);
  assert.equal(manifest.version, read("VERSION").trim(), "run: node scripts/version.mjs");
});

test("installing registers the two context menus", () => {
  const { chrome, log } = loadWorker();
  chrome.runtime.onInstalled.fire({ reason: "install" });
  assert.deepEqual(log.menus.map((m) => m.id), ["mid-download-media", "mid-download-page"]);
  assert.deepEqual(log.menus[0].contexts, ["link", "image", "video", "audio"]);
});

test("context menu sends the most specific URL with the page as referrer", async () => {
  const page = "https://site.example/page";
  const cases = [
    [{ linkUrl: "https://cdn.example/a.zip", srcUrl: "https://cdn.example/thumb.png", pageUrl: page }, "https://cdn.example/a.zip"],
    [{ srcUrl: "https://cdn.example/clip.mp4", pageUrl: page }, "https://cdn.example/clip.mp4"],
    [{ pageUrl: page }, page],
  ];
  for (const [info, expected] of cases) {
    const { chrome, log } = loadWorker();
    chrome.contextMenus.onClicked.fire(info);
    await settle();
    assert.deepEqual(log.native, [{ name: "ai.bsa.mid", message: { type: "capture", url: expected, referrer: page } }]);
    assert.deepEqual(log.badge, ["ok"]);
  }
});

test("URLs mid cannot fetch never reach the host", async () => {
  for (const url of ["blob:https://x/1b2c", "data:text/plain,hi", "chrome://settings", "javascript:alert(1)", "file:///etc/passwd", ""]) {
    const { chrome, log, ask } = loadWorker();
    chrome.contextMenus.onClicked.fire({ linkUrl: url });
    assert.equal((await ask({ type: "mid:send", url })).ok, false);
    await settle();
    assert.deepEqual(log.native, [], `${url} was sent to the host`);
  }
});

test("media is recognised by type and address; page furniture and stream pieces are not", () => {
  const { run } = loadWorker();
  const kind = (url, type, bytes = 5_000_000) => run(`classify(${JSON.stringify(url)}, ${JSON.stringify(type)}, ${bytes})`)?.kind ?? null;
  assert.equal(kind("https://cdn.example/clip.bin", "video/mp4"), "video");
  assert.equal(kind("https://cdn.example/movie.mp4?token=1", "application/octet-stream"), "video");
  assert.equal(kind("https://cdn.example/song.mp3", "audio/mpeg"), "audio");
  assert.equal(kind("https://cdn.example/live/index.m3u8", "application/vnd.apple.mpegurl", 900), "stream");
  assert.equal(kind("https://cdn.example/manifest.mpd?x=1", "application/dash+xml", 2000), "stream");
  assert.equal(kind("https://cdn.example/playlist", "application/x-mpegURL", 900), "stream");
  // Not offered: stream segments, tiny clips, ordinary page resources, unfetchable addresses.
  assert.equal(kind("https://cdn.example/seg-00012.ts", "video/mp2t"), null);
  assert.equal(kind("https://cdn.example/chunk-7.m4s", "video/mp4"), null);
  assert.equal(kind("https://cdn.example/hover-preview.mp4", "video/mp4", 80_000), null);
  assert.equal(kind("https://site.example/app.js", "text/javascript"), null);
  assert.equal(kind("blob:https://site.example/1f2e", "video/mp4"), null);
  // Pictures are not listed from response headers (the page itself reports what it shows).
  assert.equal(kind("https://images.example/photo.jpg", "image/jpeg", 850_000), null);
  // Sound clips are smaller than videos and still worth offering.
  assert.equal(kind("https://cdn.example/effect.mp3", "audio/mpeg", 90_000), "audio");
  assert.equal(kind("https://cdn.example/click.mp3", "audio/mpeg", 9_000), null);
  // Signed, split audio/video chunks: the page's address is the download, not the chunk.
  assert.equal(kind("https://rr3---sn-abc.googlevideo.com/videoplayback?expire=1&itag=248", "video/webm"), "page");
});

test("media a page loads is listed for its tab and counted on the badge", async () => {
  const { respond, ask, log } = loadWorker();
  respond(5, "https://cdn.example/movie.mp4", { "Content-Type": "video/mp4", "Content-Range": "bytes 0-999/7340032" });
  respond(5, "https://cdn.example/movie.mp4", { "Content-Type": "video/mp4", "Content-Length": "7340032" }); // the same file again
  respond(5, "https://cdn.example/live/index.m3u8", { "content-type": "application/vnd.apple.mpegurl" }, "xmlhttprequest");
  respond(5, "https://cdn.example/seg1.ts", { "Content-Type": "video/mp2t" }, "xmlhttprequest");
  respond(5, "https://site.example/style.css", { "Content-Type": "text/css" }, "stylesheet");
  respond(9, "https://other.example/song.mp3", { "Content-Type": "audio/mpeg", "Content-Length": "4000000" });
  respond(-1, "https://cdn.example/background.mp4", { "Content-Type": "video/mp4" }); // not from a tab
  await settle();

  assert.deepEqual(await ask({ type: "mid:list", tabId: 5 }), {
    // Streams are listed before files.
    items: [
      { url: "https://cdn.example/live/index.m3u8", kind: "stream", name: "index.m3u8", bytes: null },
      { url: "https://cdn.example/movie.mp4", kind: "video", name: "movie.mp4", bytes: 7340032 },
    ],
    videoPage: false,
  });
  // The content script does not know its tab id; the sender's tab is used.
  assert.equal((await ask({ type: "mid:list" }, { tab: { id: 9 } })).items[0].kind, "audio");
  assert.deepEqual(log.tabBadge, { 5: "2", 9: "1" });
  assert.deepEqual((await ask({ type: "mid:list", tabId: 77 })).items, [], "a tab with nothing seen");
});

test("windows of one file (bytestart/byteend in the address) are listed once, as the whole file", async () => {
  const { respond, ask } = loadWorker();
  const base = "https://video.cdn.example/v/t2/clip.mp4?efg=abc&_nc_ht=x";
  respond(5, `${base}&bytestart=0&byteend=915`, { "Content-Type": "video/mp4", "Content-Length": "916" }, "xmlhttprequest");
  respond(5, `${base}&bytestart=916&byteend=400000`, { "Content-Type": "video/mp4", "Content-Length": "399085" }, "xmlhttprequest");
  respond(5, "https://video.cdn.example/v/other.mp4?bytestart=0&byteend=500000&sig=1", { "Content-Type": "video/mp4", "Content-Length": "500001" }, "xmlhttprequest");
  await settle();
  assert.deepEqual((await ask({ type: "mid:list", tabId: 5 })).items, [
    { url: base, kind: "video", name: "clip.mp4", bytes: null },
    { url: "https://video.cdn.example/v/other.mp4?sig=1", kind: "video", name: "other.mp4", bytes: null },
  ]);
});

test("navigating a tab forgets the previous page's media; a YouTube-style player offers the page itself", async () => {
  const { respond, ask, log, chrome } = loadWorker();
  respond(5, "https://cdn.example/movie.mp4", { "Content-Type": "video/mp4", "Content-Length": "7340032" });
  await settle();
  respond(5, "https://www.youtube.com/watch?v=x", { "Content-Type": "text/html" }, "main_frame");
  respond(5, "https://rr1---sn-x.googlevideo.com/videoplayback?itag=248&range=0-99", { "Content-Type": "video/webm" }, "xmlhttprequest");
  await settle();
  assert.deepEqual(await ask({ type: "mid:list", tabId: 5 }), { items: [], videoPage: true });
  assert.equal(log.tabBadge[5], "1", "the video page itself counts as one thing to download");

  chrome.tabs.onRemoved.fire(5);
  await settle();
  assert.deepEqual(await ask({ type: "mid:list", tabId: 5 }), { items: [], videoPage: false });
});

test("the chosen format goes to mid, and every place offers the same formats", async () => {
  const { ask, log } = loadWorker();
  await ask({ type: "mid:send", url: "https://www.youtube.com/watch?v=x", quality: "mp3" });
  assert.equal(log.native[0].message.quality, "mp3");
  // The popup, the on-page button, the app and the engine must not drift apart.
  const wanted = ["360", "720", "1080", "4k", "mp3", "wav", "flac"].sort();
  const values = (text, pattern) => [...text.matchAll(pattern)].map((m) => m[1]).sort();
  assert.deepEqual(values(read("extension/popup.html"), /<option value="([^"]+)"/g), wanted);
  assert.deepEqual(values(read("extension/content.js"), /\["(\w+)", "(?:MP4|MP3|WAV|FLAC) · /g), wanted);
  assert.deepEqual(values(read("index.html").match(/id="m-quality">(.*?)<\/select>/s)[1], /<option value="([^"]+)"/g), wanted);
  assert.deepEqual(values(read("crates/mid-core/src/site.rs").match(/pub enum Quality \{(.*?)\n\}/s)[1], /rename = "([^"]+)"/g), wanted);
});

test("a capture tells mid what the browser would send: its identity and its cookies for that site", async () => {
  const { ask, log } = loadWorker({ siteCookies: { "cdn.example": [{ name: "session", value: "abc123" }, { name: "pref", value: "hd" }] } });
  await ask({ type: "mid:send", url: "https://cdn.example/movie.mp4", referrer: "https://site.example/watch" });
  await ask({ type: "mid:send", url: "https://other.example/file.zip" });
  assert.deepEqual(log.context, [
    { user_agent: "TestBrowser/9", cookies: "session=abc123; pref=hd" },
    { user_agent: "TestBrowser/9" }, // no cookies for that site: none sent
  ]);
});

test("the popup and the on-page button download through the worker", async () => {
  const ok = loadWorker();
  assert.deepEqual(await ok.ask({ type: "mid:send", url: "https://cdn.example/movie.mp4", referrer: "https://site.example/watch" }), { ok: true });
  assert.deepEqual(ok.log.native[0].message, { type: "capture", url: "https://cdn.example/movie.mp4", referrer: "https://site.example/watch" });

  const down = loadWorker({ host: { type: "error", message: "mid is not running" } });
  assert.deepEqual(await down.ask({ type: "mid:send", url: "https://cdn.example/movie.mp4" }), { ok: false, error: "mid is not running" });
  // Messages that are not ours are left for other listeners.
  assert.deepEqual(down.chrome.runtime.onMessage.fire({ type: "something-else" }, {}, () => {}), [false]);
});

const MB = 1024 * 1024;
/**
 * A browser download reaches the point where it gets its name. Returns what the listener
 * returned and how often it let the download go on (`suggest`).
 */
async function start(chrome, item) {
  let released = 0;
  const [held] = chrome.downloads.onDeterminingFilename.fire(item, (...args) => {
    assert.deepEqual(args, [], "mid never suggests a name of its own");
    released++;
  });
  await settle();
  return { held, released };
}

/** The messages mid gets when the browser starts `item` under `settings`. */
async function offered(settings, item) {
  const { chrome, log } = loadWorker({ settings });
  await start(chrome, { id: 1, url: "https://h.example/f", finalUrl: "https://h.example/f", ...item });
  return log.native.map((n) => n.message);
}

test("a download is never left held: unreadable settings still let the browser go on", async () => {
  const { chrome } = loadWorker({ syncBroken: true, host: { type: "error", message: "not wanted" } });
  const { held, released } = await start(chrome, { id: 1, url: "https://h.example/a.zip", filename: "a.zip", fileSize: 50 * MB });
  assert.deepEqual([held, released], [true, 1]);
});

test("every download is offered with what mid needs to judge it; the rules are mid's", async () => {
  // What is wanted is decided in crates/mid-core/src/capture.rs, from the user's settings.
  for (const item of [{ filename: "ubuntu.iso", fileSize: 4000 * MB }, { filename: "notes.txt", totalBytes: 12_000 }]) {
    const [message] = await offered({}, item);
    assert.deepEqual([message.type, message.filename, message.expect_size], ["offer", item.filename, item.fileSize ?? item.totalBytes]);
  }
  assert.equal("expect_size" in (await offered({}, { filename: "a.zip", fileSize: -1 }))[0], false, "unknown size");
});

test("the switches: off leaves everything to the browser, 'every download' does not ask the rules", async () => {
  const small = { filename: "notes.txt", fileSize: 12_000 };
  assert.deepEqual(await offered({ smart: false }, small), []);
  for (const smart of [true, false]) {
    const [message] = await offered({ smart, intercept: true }, small);
    assert.equal(message.type, "capture");
  }
});

test("a download is held while mid decides, and let go unless mid took it", async () => {
  const item = { id: 1, url: "https://h.example/a.zip", finalUrl: "https://h.example/a.zip", filename: "a.zip" };
  // Let go too early and the browser asks where to save a file mid is about to take.
  assert.deepEqual(await start(loadWorker().chrome, item), { held: true, released: 0 });
  const refusals = [{ host: { type: "error", message: "left to the browser" } }, { host: { lastError: "Native host has exited." } }, { settings: { smart: false } }];
  for (const why of refusals) {
    assert.deepEqual(await start(loadWorker(why).chrome, item), { held: true, released: 1 }, JSON.stringify(why));
  }
});

test("'Always take .psd' in the popup reaches mid", async () => {
  const { ask, log } = loadWorker();
  assert.deepEqual(await ask({ type: "mid:take-type", ext: "psd" }), { ok: true });
  assert.deepEqual(log.native[0].message, { type: "take_type", ext: "psd" });
  const off = loadWorker({ host: { type: "error", message: "mid is not running" } });
  assert.deepEqual(await off.ask({ type: "mid:take-type", ext: "psd" }), { ok: false, error: "mid is not running" });
});

const download = { id: 7, url: "https://a.example/redirect", finalUrl: "https://cdn.example/setup.zip", filename: "setup.zip", referrer: "https://a.example/", fileSize: 5 * MB };

test("a moved download asks mid to verify it, then is cancelled, removed and erased in the browser", async () => {
  const { chrome, log } = loadWorker();
  await start(chrome, download);
  assert.deepEqual(log.native[0].message, {
    type: "offer", url: "https://cdn.example/setup.zip", filename: "setup.zip", referrer: "https://a.example/",
    verify: true, expect_size: 5 * MB,
  });
  assert.deepEqual(log.cancelled, [7]);
  assert.deepEqual(log.removed, [7], "a copy the browser already finished is deleted too");
  assert.deepEqual(log.erased, [7]);
});

test("a download is never cancelled unless mid accepted it", async () => {
  const failures = [
    { lastError: "Specified native messaging host not found." }, // host not installed
    { lastError: "Native host has exited." }, // host crashed
    { type: "error", message: "mid is not running" }, // host up, app down
    { type: "error", message: "mid gets a web page instead of the file (it may need your login); left to the browser" },
  ];
  for (const host of failures) {
    const { chrome, log } = loadWorker({ host });
    await start(chrome, download);
    assert.equal(log.native.length, 1);
    assert.deepEqual([log.cancelled, log.removed, log.erased], [[], [], []], `touched although the host said ${JSON.stringify(host)}`);
  }
  // A blob: download exists only inside the browser; mid could never fetch it.
  const { chrome, log } = loadWorker({ settings: { intercept: true } });
  const blob = await start(chrome, { id: 9, url: "blob:https://x/1", finalUrl: "blob:https://x/1", filename: "export.csv" });
  assert.equal(blob.released, 1);
  assert.deepEqual([log.native, log.cancelled], [[], []]);
});

test("'Move to mid' hands over a download the browser is already running", async () => {
  const running = { id: 3, url: "https://cdn.example/big.iso", finalUrl: "https://cdn.example/big.iso", filename: "/Users/me/Downloads/big.iso", totalBytes: 700 * MB };
  const moved = loadWorker({ settings: { smart: false }, browserDownloads: [running] });
  assert.deepEqual(await moved.ask({ type: "mid:move", id: 3 }), { ok: true });
  // Only the file name is sent, never the local path.
  assert.deepEqual(moved.log.native[0].message, { type: "capture", url: "https://cdn.example/big.iso", filename: "big.iso", verify: true, expect_size: 700 * MB });
  await settle();
  assert.deepEqual(moved.log.cancelled, [3]);

  const refused = loadWorker({ host: { type: "error", message: "mid is not running" }, browserDownloads: [running] });
  assert.deepEqual(await refused.ask({ type: "mid:move", id: 3 }), { ok: false, error: "mid is not running" });
  assert.deepEqual(refused.log.cancelled, []);
  assert.deepEqual(await refused.ask({ type: "mid:move", id: 99 }), { ok: false, error: "that download is gone" });
});

test("options page loads and saves both switches", () => {
  const stored = { smart: false }; // intercept not stored: its default (off) applies
  const boxes = { smart: { checked: null }, intercept: { checked: null } };
  for (const box of Object.values(boxes)) box.addEventListener = (name, fn) => (box[name] = fn);
  const context = vm.createContext({
    document: { getElementById: (id) => boxes[id] },
    chrome: { storage: { sync: { get: (defaults, done) => done({ ...defaults, ...stored }), set: (v) => Object.assign(stored, v) } } },
  });
  vm.runInContext(read("extension/options.js"), context);
  assert.deepEqual([boxes.smart.checked, boxes.intercept.checked], [false, false], "stored values and defaults are shown");
  boxes.smart.checked = true;
  boxes.smart.change();
  assert.deepEqual(stored, { smart: true }, "a change is stored");
});

test("installing or starting the browser tells mid which browser this is", () => {
  const nav = { userAgent: "Mozilla/5.0 Edg/131", userAgentData: { brands: [{ brand: "Chromium" }, { brand: "Microsoft Edge" }] } };
  const { chrome, log } = loadWorker({ nav });
  chrome.runtime.onInstalled.fire({ reason: "install" });
  chrome.runtime.onStartup.fire();
  const pings = log.native.filter((n) => n.message.type === "ping");
  assert.deepEqual(pings, [
    { name: "ai.bsa.mid", message: { type: "ping", browser: "edge" } },
    { name: "ai.bsa.mid", message: { type: "ping", browser: "edge" } },
  ]);
});

test("each browser is named the way mid knows it", () => {
  const id = (nav) => loadWorker({ nav }).run("browserId()");
  const brands = (...names) => ({ userAgent: "x", userAgentData: { brands: names.map((brand) => ({ brand })) } });
  assert.equal(id(brands("Chromium", "Google Chrome")), "chrome");
  assert.equal(id(brands("Chromium", "Brave")), "brave");
  assert.equal(id({ ...brands("Chromium"), brave: {} }), "brave");
  assert.equal(id(brands("Chromium")), "chromium");
  assert.equal(id({ userAgent: "x" }), "chromium");
});

test("a missing host is not an error", () => {
  const { chrome } = loadWorker({ host: { lastError: "Specified native messaging host not found." } });
  assert.doesNotThrow(() => chrome.runtime.onInstalled.fire({ reason: "install" }));
});
