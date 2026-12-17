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
function loadWorker({ host = { type: "ok", message: "queued #1" }, intercept = false } = {}) {
  const log = { native: [], menus: [], cancelled: [], erased: [], badge: [], title: [], tabBadge: {} };
  const session = {}; // chrome.storage.session
  const chrome = {
    runtime: {
      lastError: undefined,
      onInstalled: event(),
      onMessage: event(),
      sendNativeMessage(name, message, callback) {
        // Copy into this realm: objects made inside the vm context have foreign prototypes.
        log.native.push({ name, message: JSON.parse(JSON.stringify(message)) });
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
      cancel: (id, done) => (log.cancelled.push(id), done()),
      erase: ({ id }) => log.erased.push(id),
    },
    storage: {
      sync: { get: (defaults, done) => done({ ...defaults, intercept }) },
      session: {
        get: async (key) => (key in session ? { [key]: JSON.parse(session[key]) } : {}),
        set: async (entries) => Object.entries(entries).forEach(([k, v]) => (session[k] = JSON.stringify(v))),
        remove: async (key) => delete session[key],
      },
    },
    webRequest: { onHeadersReceived: event() },
    tabs: { onRemoved: event() },
  };
  const context = vm.createContext({ chrome, console: { warn() {}, log() {} }, setTimeout: () => 0, URL });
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
  assert.deepEqual([...manifest.permissions].sort(), ["contextMenus", "downloads", "nativeMessaging", "storage", "webRequest"]);
  // Seeing media on any page needs access to every page; nothing narrower can detect it.
  assert.deepEqual(manifest.host_permissions, ["<all_urls>"]);
  const scripts = manifest.content_scripts.flatMap((entry) => entry.js);
  for (const file of [manifest.background.service_worker, manifest.options_ui.page, "options.js", manifest.action.default_popup, "popup.js", ...scripts]) {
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
  const setup = read("crates/mid-cli/src/setup.rs");
  assert.equal(setup.match(/EXTENSION_ID: &str = "([a-p]{32})"/)[1], id, "setup.rs allows a different extension id");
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
  // Signed, split audio/video chunks cannot be turned into a file by mid.
  assert.equal(kind("https://rr3---sn-abc.googlevideo.com/videoplayback?expire=1&itag=248", "video/webm"), "unsupported");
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
    items: [
      { url: "https://cdn.example/movie.mp4", kind: "video", name: "movie.mp4", bytes: 7340032 },
      { url: "https://cdn.example/live/index.m3u8", kind: "stream", name: "index.m3u8", bytes: null },
    ],
    unsupported: false,
  });
  // The content script does not know its tab id; the sender's tab is used.
  assert.equal((await ask({ type: "mid:list" }, { tab: { id: 9 } })).items[0].kind, "audio");
  assert.deepEqual(log.tabBadge, { 5: "2", 9: "1" });
  assert.deepEqual((await ask({ type: "mid:list", tabId: 77 })).items, [], "a tab with nothing seen");
});

test("navigating a tab forgets the previous page's media; adaptive players are flagged", async () => {
  const { respond, ask, log, chrome } = loadWorker();
  respond(5, "https://cdn.example/movie.mp4", { "Content-Type": "video/mp4", "Content-Length": "7340032" });
  await settle();
  respond(5, "https://www.youtube.com/watch?v=x", { "Content-Type": "text/html" }, "main_frame");
  respond(5, "https://rr1---sn-x.googlevideo.com/videoplayback?itag=248&range=0-99", { "Content-Type": "video/webm" }, "xmlhttprequest");
  await settle();
  assert.deepEqual(await ask({ type: "mid:list", tabId: 5 }), { items: [], unsupported: true });
  assert.equal(log.tabBadge[5], "");

  chrome.tabs.onRemoved.fire(5);
  await settle();
  assert.deepEqual(await ask({ type: "mid:list", tabId: 5 }), { items: [], unsupported: false });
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

const download = { id: 7, url: "https://a.example/redirect", finalUrl: "https://cdn.example/setup.zip", filename: "setup.zip", referrer: "https://a.example/" };

test("interception is off by default: browser downloads are untouched", async () => {
  const { chrome, log } = loadWorker({ intercept: false });
  const returned = chrome.downloads.onDeterminingFilename.fire(download);
  await settle();
  assert.deepEqual(log.native, []);
  assert.deepEqual(log.cancelled, []);
  assert.deepEqual(returned, [undefined], "the listener must not claim it will suggest a filename");
});

test("intercepted download is handed to mid, then cancelled and erased in the browser", async () => {
  const { chrome, log } = loadWorker({ intercept: true });
  chrome.downloads.onDeterminingFilename.fire(download);
  await settle();
  assert.deepEqual(log.native[0].message, {
    type: "capture", url: "https://cdn.example/setup.zip", filename: "setup.zip", referrer: "https://a.example/",
  });
  assert.deepEqual(log.cancelled, [7]);
  assert.deepEqual(log.erased, [7]);
});

test("a download is never cancelled unless mid accepted it", async () => {
  const failures = [
    { lastError: "Specified native messaging host not found." }, // host not installed
    { lastError: "Native host has exited." }, // host crashed
    { type: "error", message: "mid is not running" }, // host up, app down
  ];
  for (const host of failures) {
    const { chrome, log } = loadWorker({ intercept: true, host });
    chrome.downloads.onDeterminingFilename.fire(download);
    await settle();
    assert.equal(log.native.length, 1);
    assert.deepEqual(log.cancelled, [], `cancelled although the host said ${JSON.stringify(host)}`);
  }
  // A blob: download exists only inside the browser; mid could never fetch it.
  const { chrome, log } = loadWorker({ intercept: true });
  chrome.downloads.onDeterminingFilename.fire({ id: 9, url: "blob:https://x/1", finalUrl: "blob:https://x/1", filename: "export.csv" });
  await settle();
  assert.deepEqual([log.native, log.cancelled], [[], []]);
});

test("options page loads and persists the intercept toggle", () => {
  const stored = { intercept: true };
  const listeners = {};
  const box = { checked: false, addEventListener: (name, fn) => (listeners[name] = fn) };
  const context = vm.createContext({
    document: { getElementById: (id) => (id === "intercept" ? box : null) },
    chrome: { storage: { sync: { get: (defaults, done) => done({ ...defaults, ...stored }), set: (v) => Object.assign(stored, v) } } },
  });
  vm.runInContext(read("extension/options.js"), context);
  assert.equal(box.checked, true, "the stored value is shown");
  box.checked = false;
  listeners.change();
  assert.equal(stored.intercept, false, "a change is stored");
});
