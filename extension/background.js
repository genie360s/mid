// mid browser extension — MV3 service worker (Chrome + Edge).
//
// Finds media on the pages you visit and hands downloads to the mid app through the native-messaging host `ai.bsa.mid` (the `mid`
// binary itself), which forwards them to the running host — the desktop app or `mid daemon`.
// Covered by tests/extension/unit.test.mjs (mocked `chrome`) and tests/extension/e2e.mjs (a
// real browser, the real host).

const HOST = "ai.bsa.mid";
// mid fetches the URL itself, so only schemes it can reach from outside the browser qualify
// (a `blob:` or `data:` URL only exists inside the page that made it).
const FETCHABLE = /^(https?|ftp):\/\//i;

/** Offer `payload.url` to mid. Resolves `{ ok: true }` or `{ ok: false, error }`; never rejects. */
function sendToMid(payload) {
  return new Promise((resolve) => {
    if (!FETCHABLE.test(payload.url || "")) {
      resolve({ ok: false, error: "mid can only download http, https and ftp links" });
      return;
    }
    chrome.runtime.sendNativeMessage(HOST, { type: "capture", ...payload }, (reply) => {
      const error = chrome.runtime.lastError
        ? chrome.runtime.lastError.message
        : !reply
          ? "no reply from mid"
          : reply.type === "error"
            ? reply.message
            : null;
      resolve(error ? { ok: false, error } : { ok: true });
    });
  });
}

/** Show the outcome on the toolbar button for a few seconds (no notification permission needed). */
function flash(result) {
  chrome.action.setBadgeBackgroundColor({ color: result.ok ? "#2dd4bf" : "#f87171" });
  chrome.action.setBadgeText({ text: result.ok ? "ok" : "!" });
  chrome.action.setTitle({ title: result.ok ? "Sent to mid" : `mid: ${result.error}` });
  setTimeout(() => chrome.action.setBadgeText({ text: "" }), 4000);
  if (!result.ok) console.warn("[mid]", result.error);
  return result;
}

// Context menus: right-click a link / media / page → send to mid.
chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({
      id: "mid-download-media",
      title: "Download with mid",
      contexts: ["link", "image", "video", "audio"],
    });
    chrome.contextMenus.create({
      id: "mid-download-page",
      title: "Download this page URL with mid",
      contexts: ["page"],
    });
  });
});

chrome.contextMenus.onClicked.addListener((info) => {
  const url = info.linkUrl || info.srcUrl || info.pageUrl;
  if (url) sendToMid({ url, referrer: info.pageUrl }).then(flash);
});

// ---- media detection --------------------------------------------------------------------
//
// Every response a page loads is looked at (headers only, nothing is read or stored beyond
// the URL): videos, audio and HLS/DASH stream manifests are remembered per tab, counted on the
// toolbar badge, listed in the popup, and offered by the on-page button (content.js).

const STREAM_TYPES = /^(application\/(vnd\.apple\.mpegurl|x-mpegurl|dash\+xml)|audio\/(x-)?mpegurl)/i;
const MEDIA_FILE = /\.(mp4|m4v|webm|mkv|mov|avi|flv|mp3|m4a|aac|ogg|oga|opus|wav|flac)(?:$|[?#])/i;
const STREAM_FILE = /\.(m3u8|mpd)(?:$|[?#])/i;
// Pieces of a stream, not something to download on their own.
const SEGMENT = /\.(ts|m4s|cmfv|cmfa|aac\.ts)(?:$|[?#])|^video\/mp2t/i;
// Players that deliver signed, split audio/video chunks (YouTube and similar). mid has no
// way to turn those into a file, so they are recognised only to tell the user why.
const ADAPTIVE_CHUNKS = /^https?:\/\/[^/]*\.googlevideo\.com\/videoplayback/i;
// Smaller media is page furniture: hover previews, notification sounds.
const MIN_BYTES = 300 * 1024;
const MAX_PER_TAB = 40;

/**
 * Decide whether a response is media worth offering. Returns `{ kind }` with kind
 * "stream" | "video" | "audio", `{ kind: "unsupported" }` for adaptive chunk players, or null.
 */
function classify(url, contentType, bytes) {
  if (!FETCHABLE.test(url)) return null;
  if (ADAPTIVE_CHUNKS.test(url)) return { kind: "unsupported" };
  const type = (contentType || "").toLowerCase();
  if (STREAM_TYPES.test(type) || STREAM_FILE.test(url)) return { kind: "stream" };
  if (SEGMENT.test(url) || SEGMENT.test(type)) return null;
  const kind = type.startsWith("video/") ? "video" : type.startsWith("audio/") ? "audio" : MEDIA_FILE.test(url) ? "video" : null;
  if (!kind) return null;
  if (bytes !== null && bytes < MIN_BYTES) return null;
  return { kind: /\.(mp3|m4a|aac|ogg|oga|opus|wav|flac)(?:$|[?#])/i.test(url) ? "audio" : kind };
}

/** A display name for a media URL: its last path segment, decoded. */
function nameOf(url) {
  try {
    const last = new URL(url).pathname.split("/").filter(Boolean).pop() || "";
    return decodeURIComponent(last) || new URL(url).hostname;
  } catch {
    return url;
  }
}

const tabKey = (tabId) => `tab:${tabId}`;
// The worker is stopped when idle, so what was found lives in session storage, not in memory.
const loadTab = (tabId) => chrome.storage.session.get(tabKey(tabId)).then((all) => all[tabKey(tabId)] || { items: [], unsupported: false });
// Responses arrive in bursts; apply updates one after another so none overwrites another.
let queue = Promise.resolve();
function updateTab(tabId, change) {
  queue = queue.then(async () => {
    const state = await loadTab(tabId);
    change(state);
    await chrome.storage.session.set({ [tabKey(tabId)]: state });
    chrome.action.setBadgeBackgroundColor({ tabId, color: "#2dd4bf" });
    chrome.action.setBadgeText({ tabId, text: state.items.length ? String(state.items.length) : "" });
  }).catch(() => {}); // the tab may already be gone
  return queue;
}

function onResponse(details) {
  if (details.tabId < 0) return;
  if (details.type === "main_frame") {
    // A new page in this tab: forget what the previous one loaded.
    updateTab(details.tabId, (state) => Object.assign(state, { items: [], unsupported: false }));
    return;
  }
  const header = (name) => (details.responseHeaders || []).find((h) => h.name.toLowerCase() === name)?.value;
  // A ranged reply reports the whole size after the slash: "bytes 0-999/123456".
  const total = /\/(\d+)\s*$/.exec(header("content-range") || "")?.[1] ?? header("content-length");
  const bytes = total ? Number(total) : null;
  const found = classify(details.url, header("content-type"), bytes);
  if (!found) return;
  updateTab(details.tabId, (state) => {
    if (found.kind === "unsupported") return void (state.unsupported = true);
    if (state.items.length >= MAX_PER_TAB || state.items.some((item) => item.url === details.url)) return;
    state.items.push({ url: details.url, kind: found.kind, name: nameOf(details.url), bytes });
  });
}
chrome.webRequest.onHeadersReceived.addListener(onResponse, { urls: ["http://*/*", "https://*/*"] }, ["responseHeaders"]);
chrome.tabs.onRemoved.addListener((tabId) => chrome.storage.session.remove(tabKey(tabId)));

// The popup and the on-page button ask for the list and send downloads through here.
chrome.runtime.onMessage.addListener((message, sender, respond) => {
  const tabId = message.tabId ?? sender.tab?.id;
  if (message.type === "mid:list") {
    loadTab(tabId).then(respond);
  } else if (message.type === "mid:send") {
    sendToMid({ url: message.url, referrer: message.referrer }).then(respond);
  } else if (message.type === "mid:move") {
    // "Move to mid" in the popup, for a download the browser is already running.
    chrome.downloads.search({ id: message.id }).then(([item]) =>
      item ? moveToMid(item) : { ok: false, error: "that download is gone" }).then(respond);
  } else {
    return false;
  }
  return true; // the reply is sent asynchronously
});

// ---- smart downloads -------------------------------------------------------------------
//
// A download the browser has started can be moved to mid: automatically, when "Smart
// downloads" is on and the file is worth it, or by hand from the popup ("Move to mid").
// Either way mid first verifies it can fetch the very same file (see Host::capture), and the
// browser's own download is stopped only after mid has accepted — if mid is not running, is
// not installed, or would get a login page instead, the browser simply carries on.

const SETTINGS = { smart: true, intercept: false }; // defaults; `intercept` = move everything
const SMART_MIN_BYTES = 2 * 1024 * 1024;
// Worth a download manager whatever the size: archives, images of disks, installers, media.
const SMART_TYPES = /\.(zip|rar|7z|gz|tgz|bz2|xz|zst|tar|iso|img|dmg|pkg|exe|msi|msix|deb|rpm|appimage|apk|jar|mp4|m4v|mkv|webm|mov|avi|flv|mp3|m4a|flac|wav|ogg|opus)$/i;

/** Should this browser download be moved to mid under the user's settings? */
function worthMoving(item, settings) {
  if (settings.intercept) return true;
  if (!settings.smart) return false;
  return item.fileSize >= SMART_MIN_BYTES || item.totalBytes >= SMART_MIN_BYTES || SMART_TYPES.test(item.filename || "");
}

/** Offer a browser download to mid; on acceptance stop and remove the browser's own copy. */
async function moveToMid(item) {
  const size = Math.max(item.fileSize || 0, item.totalBytes || 0);
  const result = await sendToMid({
    url: item.finalUrl || item.url,
    // Only the name: a download already in progress reports its full local path.
    filename: (item.filename || "").split(/[\\/]/).pop() || undefined,
    referrer: item.referrer || undefined,
    verify: true,
    expect_size: size > 0 ? size : undefined,
  });
  if (result.ok) {
    // A small file may already have finished in the browser by now: cancelling does nothing
    // then, so its copy is removed as well (an error here just means there was no file).
    chrome.downloads.cancel(item.id, () =>
      chrome.downloads.removeFile(item.id, () => {
        void chrome.runtime.lastError;
        chrome.downloads.erase({ id: item.id });
      }));
  }
  return result;
}

chrome.downloads.onDeterminingFilename.addListener((item) => {
  chrome.storage.sync.get(SETTINGS, (settings) => {
    if (worthMoving(item, settings)) moveToMid(item).then((result) => result.ok && flash(result));
  });
  // No filename suggestion from us; returning nothing lets the browser proceed normally.
});
