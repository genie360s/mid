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
  const log = { native: [], menus: [], cancelled: [], erased: [], badge: [], title: [] };
  const chrome = {
    runtime: {
      lastError: undefined,
      onInstalled: event(),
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
      onClicked: event(),
      setBadgeText: ({ text }) => log.badge.push(text),
      setBadgeBackgroundColor() {},
      setTitle: ({ title }) => log.title.push(title),
    },
    downloads: {
      onDeterminingFilename: event(),
      cancel: (id, done) => (log.cancelled.push(id), done()),
      erase: ({ id }) => log.erased.push(id),
    },
    storage: { sync: { get: (defaults, done) => done({ ...defaults, intercept }) } },
  };
  const context = vm.createContext({ chrome, console: { warn() {}, log() {} }, setTimeout: () => 0 });
  vm.runInContext(read("extension/background.js"), context, { filename: "background.js" });
  return { chrome, log };
}

/** Let the promise chains behind a fired event settle. */
const settle = () => new Promise((resolve) => setImmediate(resolve));

test("manifest is a valid MV3 manifest for Chrome and Edge", () => {
  assert.equal(manifest.manifest_version, 3);
  // activeTab is what lets the toolbar button read the current tab's URL (granted per click).
  assert.deepEqual([...manifest.permissions].sort(), ["activeTab", "contextMenus", "downloads", "nativeMessaging", "storage"]);
  assert.equal(manifest.host_permissions, undefined, "no site access is requested");
  for (const file of [manifest.background.service_worker, manifest.options_ui.page, "options.js"]) {
    assert.ok(existsSync(new URL(`extension/${file}`, root)), `${file} is missing`);
  }
  assert.match(read("extension/options.html"), /<script src="options\.js"><\/script>/);
  assert.doesNotMatch(read("extension/options.html"), /<script>(?!<)/, "MV3 forbids inline scripts");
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
    const { chrome, log } = loadWorker();
    chrome.contextMenus.onClicked.fire({ linkUrl: url });
    chrome.action.onClicked.fire({ url });
    await settle();
    assert.deepEqual(log.native, [], `${url} was sent to the host`);
  }
});

test("toolbar button sends the tab URL and reports a failure on the badge", async () => {
  const ok = loadWorker();
  ok.chrome.action.onClicked.fire({ url: "https://host.example/file.pdf" });
  await settle();
  assert.deepEqual(ok.log.native[0].message, { type: "capture", url: "https://host.example/file.pdf" });

  const down = loadWorker({ host: { type: "error", message: "mid is not running" } });
  down.chrome.action.onClicked.fire({ url: "https://host.example/file.pdf" });
  await settle();
  assert.deepEqual(down.log.badge, ["!"]);
  assert.deepEqual(down.log.title, ["mid: mid is not running"]);

  const tabless = loadWorker();
  tabless.chrome.action.onClicked.fire(undefined);
  tabless.chrome.action.onClicked.fire({});
  await settle();
  assert.deepEqual(tabless.log.native, []);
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
