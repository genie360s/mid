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

/** The browser's cookies for `url` as a `Cookie` header value ("" when there are none). */
async function cookiesFor(url) {
  try {
    const cookies = await chrome.cookies.getAll({ url });
    return cookies.map((c) => `${c.name}=${c.value}`).join("; ");
  } catch {
    return "";
  }
}

/**
 * Offer `payload.url` to mid. Resolves `{ ok: true }` or `{ ok: false, error }`; never rejects.
 * mid fetches the file itself, so it is told what this browser would send for it — its
 * identity and its cookies for that site (plus the page address the caller passes as
 * `referrer`). Many media and file servers refuse a request without them. They go only to
 * mid on this machine.
 * `type` is "offer" when nobody asked mid for this download (see below).
 */
async function sendToMid(payload, type = "capture") {
  if (!FETCHABLE.test(payload.url || "")) {
    return { ok: false, error: "mid can only download http, https and ftp links" };
  }
  const cookies = await cookiesFor(payload.url);
  return askMid({ type, ...payload, user_agent: navigator.userAgent, ...(cookies ? { cookies } : {}) });
}

/** Send one message to mid. Resolves `{ ok: true }` or `{ ok: false, error }`; never rejects. */
function askMid(message) {
  return new Promise((resolve) => {
    chrome.runtime.sendNativeMessage(HOST, message, (reply) => {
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
  chrome.action.setBadgeBackgroundColor({ color: result.ok ? "#ffb547" : "#ef4444" });
  chrome.action.setBadgeText({ text: result.ok ? "ok" : "!" });
  chrome.action.setTitle({ title: result.ok ? "Sent to mid" : `mid: ${result.error}` });
  setTimeout(() => chrome.action.setBadgeText({ text: "" }), 4000);
  if (!result.ok) console.warn("[mid]", result.error);
  return result;
}

/** Which browser this is, named the way mid knows it (`edge`, `chrome`, `brave`, `chromium`). */
function browserId() {
  const brands = (navigator.userAgentData?.brands || []).map((b) => b.brand);
  if (brands.includes("Microsoft Edge")) return "edge";
  if (navigator.brave || brands.includes("Brave")) return "brave";
  if (brands.includes("Google Chrome")) return "chrome";
  return "chromium";
}

/**
 * Tell mid the extension is installed in this browser, so the app can stop asking the user to
 * set it up. A ping never starts mid; if mid is not running this quietly does nothing.
 */
function announce() {
  chrome.runtime.sendNativeMessage(HOST, { type: "ping", browser: browserId() }, () => void chrome.runtime.lastError);
}
chrome.runtime.onStartup.addListener(announce);

// Context menus: right-click a link / media / page → send to mid.
chrome.runtime.onInstalled.addListener(() => {
  announce();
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
// Pictures are not found this way — image responses often carry no size, and a page loads
// hundreds of them — but from what the page actually displays (see content.js, "mid:images").

const STREAM_TYPES = /^(application\/(vnd\.apple\.mpegurl|x-mpegurl|dash\+xml)|audio\/(x-)?mpegurl)/i;
const MEDIA_FILE = /\.(mp4|m4v|webm|mkv|mov|avi|flv|mp3|m4a|aac|ogg|oga|opus|wav|flac)(?:$|[?#])/i;
const STREAM_FILE = /\.(m3u8|mpd)(?:$|[?#])/i;
// Pieces of a stream, not something to download on their own.
const SEGMENT = /\.(ts|m4s|cmfv|cmfa|aac\.ts)(?:$|[?#])|^video\/mp2t/i;
// Players that deliver signed, split audio/video chunks (YouTube). The chunks are no use on
// their own; what mid needs is the address of the page, so the page itself is offered.
const ADAPTIVE_CHUNKS = /^https?:\/\/[^/]*\.googlevideo\.com\/videoplayback/i;
// Below these sizes it is page furniture: hover previews, UI sounds.
const MIN_BYTES = { video: 300 * 1024, audio: 60 * 1024 };
const MAX_PER_TAB = 40;

/**
 * Decide whether a response is media worth offering. Returns `{ kind }` with kind
 * "stream" | "video" | "audio", `{ kind: "page" }` when the page's own address is the download, or null.
 */
function classify(url, contentType, bytes) {
  if (!FETCHABLE.test(url)) return null;
  if (ADAPTIVE_CHUNKS.test(url)) return { kind: "page" };
  const type = (contentType || "").toLowerCase();
  if (STREAM_TYPES.test(type) || STREAM_FILE.test(url)) return { kind: "stream" };
  if (SEGMENT.test(url) || SEGMENT.test(type)) return null;
  let kind = type.startsWith("video/") ? "video" : type.startsWith("audio/") ? "audio" : MEDIA_FILE.test(url) ? "video" : null;
  if (!kind) return null;
  if (/\.(mp3|m4a|aac|ogg|oga|opus|wav|flac)(?:$|[?#])/i.test(url)) kind = "audio";
  if (bytes !== null && bytes < MIN_BYTES[kind]) return null;
  return { kind };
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
const loadTab = (tabId) => chrome.storage.session.get(tabKey(tabId)).then((all) => all[tabKey(tabId)] || { items: [], videoPage: false });
// Responses arrive in bursts; apply updates one after another so none overwrites another.
let queue = Promise.resolve();
function updateTab(tabId, change) {
  queue = queue.then(async () => {
    const state = await loadTab(tabId);
    change(state);
    await chrome.storage.session.set({ [tabKey(tabId)]: state });
    chrome.action.setBadgeBackgroundColor({ tabId, color: "#ffb547" });
    chrome.action.setBadgeText({ tabId, text: String(state.items.length + (state.videoPage ? 1 : 0) || "") });
  }).catch(() => {}); // the tab may already be gone
  return queue;
}

function onResponse(details) {
  if (details.tabId < 0) return;
  if (details.type === "main_frame") {
    // A new page in this tab: forget what the previous one loaded.
    updateTab(details.tabId, (state) => Object.assign(state, { items: [], videoPage: false }));
    return;
  }
  const header = (name) => (details.responseHeaders || []).find((h) => h.name.toLowerCase() === name)?.value;
  // A ranged reply reports the whole size after the slash: "bytes 0-999/123456".
  const total = /\/(\d+)\s*$/.exec(header("content-range") || "")?.[1] ?? header("content-length");
  const bytes = total ? Number(total) : null;
  const found = classify(details.url, header("content-type"), bytes);
  if (!found) return;
  // Some players fetch a file in windows named in the address itself (`bytestart`/`byteend`).
  // The address without them is the whole file — and all its windows are one item.
  const url = details.url.replace(/([?&])(bytestart|byteend)=\d+/g, "$1").replace(/[?&]+$/, "").replace(/\?&+/, "?").replace(/&&+/g, "&");
  const windowed = url !== details.url;
  updateTab(details.tabId, (state) => {
    if (found.kind === "page") return void (state.videoPage = true);
    if (state.items.some((item) => item.url === url)) return;
    // A window's size says nothing about the whole file.
    state.items.push({ url, kind: found.kind, name: nameOf(url), bytes: windowed ? null : bytes });
    // Streams first, then video, then audio.
    const rank = { stream: 0, video: 1, audio: 2 };
    state.items.sort((a, b) => rank[a.kind] - rank[b.kind]);
    state.items.length = Math.min(state.items.length, MAX_PER_TAB);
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
    sendToMid({ url: message.url, referrer: message.referrer, quality: message.quality }).then(respond);
  } else if (message.type === "mid:move") {
    // "Move to mid" in the popup, for a download the browser is already running.
    chrome.downloads.search({ id: message.id }).then(([item]) =>
      item ? moveToMid(item) : { ok: false, error: "that download is gone" }).then(respond);
  } else if (message.type === "mid:take-type") {
    // "Always take .psd" in the popup: from now on, in every browser.
    askMid({ type: "take_type", ext: message.ext }).then(respond);
  } else {
    return false;
  }
  return true; // the reply is sent asynchronously
});

// ---- downloads the browser starts --------------------------------------------------------
//
// Every download is held at the point where the browser is about to name it, and offered to
// mid. While it is held the browser shows nothing: no Save dialog, no download bubble. mid
// answers by the user's rules (Options in the app; crates/mid-core/src/capture.rs) and checks
// it can fetch the very same file (Host::capture). Only once mid has accepted is the browser's
// download cancelled. On any other answer it is let go and the browser carries on as if
// nothing had happened: mid does not want it, is not installed, or would get a login page.

const SETTINGS = { smart: true, intercept: false }; // defaults; `intercept` = move everything

/**
 * Hand a browser download to mid; on acceptance stop and remove the browser's own copy.
 * `offer`: nobody asked for this one, so mid takes it only if the user's rules want it.
 */
async function moveToMid(item, offer = false) {
  const size = Math.max(item.fileSize || 0, item.totalBytes || 0);
  const result = await sendToMid({
    url: item.finalUrl || item.url,
    // Only the name: a download already in progress reports its full local path.
    filename: (item.filename || "").split(/[\\/]/).pop() || undefined,
    referrer: item.referrer || undefined,
    verify: true,
    expect_size: size > 0 ? size : undefined,
  }, offer ? "offer" : "capture");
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

chrome.downloads.onDeterminingFilename.addListener((item, suggest) => {
  chrome.storage.sync.get(SETTINGS, async (stored) => {
    // Any failure (storage unreadable, mid unreachable) must still release the download, or
    // the browser holds it with nothing on screen.
    try {
      const settings = stored ?? SETTINGS;
      const result = settings.smart || settings.intercept ? await moveToMid(item, !settings.intercept) : { ok: false };
      if (result.ok) return flash(result);
    } catch (e) {
      console.warn("mid: could not take the download", e);
    }
    suggest(); // no name of our own: the browser proceeds normally
  });
  // Hold it until then. A browser that gets no answer stops waiting by itself (about 15 s).
  return true;
});
