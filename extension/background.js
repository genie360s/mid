// mid browser extension — MV3 service worker (Chrome + Edge).
//
// Hands downloads to the mid app through the native-messaging host `ai.bsa.mid` (the `mid`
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

// Toolbar button: send the current tab's URL.
chrome.action.onClicked.addListener((tab) => {
  if (tab && tab.url) sendToMid({ url: tab.url }).then(flash);
});

// Optional interception: route ordinary browser downloads to mid. The browser's own download
// is cancelled only *after* mid has accepted it — if mid is not running, not installed, or
// refuses the URL, the browser simply carries on and nothing is lost.
chrome.downloads.onDeterminingFilename.addListener((item) => {
  chrome.storage.sync.get({ intercept: false }, async (cfg) => {
    if (!cfg.intercept) return;
    const result = await sendToMid({
      url: item.finalUrl || item.url,
      filename: item.filename,
      referrer: item.referrer,
    });
    if (!result.ok) return; // leave the browser download alone
    chrome.downloads.cancel(item.id, () => chrome.downloads.erase({ id: item.id }));
    flash(result);
  });
  // No filename suggestion from us; returning nothing lets the browser proceed normally.
});
