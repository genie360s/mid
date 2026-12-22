// mid — toolbar popup: the media found on the current tab, each with a Download button.
const $ = (id) => document.getElementById(id);
const megabytes = (bytes) => (bytes ? ` · ${(bytes / 1048576).toFixed(1)} MB` : "");

/** Send one URL to mid and report the outcome on `button` and in the status line. */
async function download(button, url, referrer, quality) {
  button.disabled = true;
  const result = await chrome.runtime.sendMessage({ type: "mid:send", url, referrer, quality });
  button.textContent = result.ok ? "Sent ✓" : "Failed";
  $("status").textContent = result.ok ? "" : `mid: ${result.error}`;
  if (!result.ok) button.disabled = false;
}

async function render() {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  const state = await chrome.runtime.sendMessage({ type: "mid:list", tabId: tab.id });
  $("count").textContent = state.items.length ? `${state.items.length} found on this page` : "";
  $("items").replaceChildren(...state.items.map((item) => {
    const row = document.createElement("li");
    const info = Object.assign(document.createElement("div"), { className: "info", title: item.url });
    info.append(
      Object.assign(document.createElement("div"), { className: "name", textContent: item.name }),
      Object.assign(document.createElement("div"), { className: "meta", textContent: `${item.kind}${megabytes(item.bytes)}` }),
    );
    const button = Object.assign(document.createElement("button"), { textContent: "Download" });
    button.addEventListener("click", () => download(button, item.url, tab.url));
    row.append(info, button);
    return row;
  }));
  // A page whose player has no file behind it (YouTube): the page's address is what mid needs.
  $("video").hidden = !state.videoPage;
  const { quality } = await chrome.storage.sync.get({ quality: "1080" });
  // The last choice, if this version offers it (another device may have stored a newer one).
  if ([...$("quality").options].some((o) => o.value === quality)) $("quality").value = quality;
  $("quality").addEventListener("change", () => chrome.storage.sync.set({ quality: $("quality").value }));
  $("video-download").addEventListener("click", () => download($("video-download"), tab.url, tab.url, $("quality").value));

  if (!state.items.length && !state.videoPage) {
    const empty = Object.assign(document.createElement("li"), { className: "empty" });
    empty.textContent = "No video, audio or stream seen on this page yet. Start playback and open this again.";
    $("items").append(empty);
  }
  $("page").addEventListener("click", () => download($("page"), tab.url));

  // Pictures the page is showing (asked of the page itself; absent on pages extensions cannot run in).
  const pictures = await chrome.tabs.sendMessage(tab.id, { type: "mid:images" }, { frameId: 0 }).catch(() => []);
  $("pictures-title").textContent = pictures.length ? `Pictures on this page (${pictures.length})` : "";
  $("pictures").replaceChildren(...pictures.map((picture) => {
    const row = document.createElement("li");
    const name = picture.url.split(/[?#]/)[0].split("/").pop() || "picture";
    const info = Object.assign(document.createElement("div"), { className: "info", title: picture.url });
    info.append(
      Object.assign(document.createElement("div"), { className: "name", textContent: name }),
      Object.assign(document.createElement("div"), { className: "meta", textContent: `image · ${picture.width}×${picture.height}` }),
    );
    const button = Object.assign(document.createElement("button"), { textContent: "Download" });
    button.addEventListener("click", () => download(button, picture.url, tab.url));
    row.append(info, button);
    return row;
  }));

  // The per-browser switch; what mid takes is set in the app.
  const settings = await chrome.storage.sync.get({ smart: true, intercept: false });
  const show = () => ($("smart-state").textContent = settings.intercept ? "everything" : settings.smart ? "on" : "off");
  $("smart").checked = settings.smart || settings.intercept;
  show();
  $("smart").addEventListener("change", () => {
    // Switching it off turns off "move everything" too; switching it on means mid's own rules.
    Object.assign(settings, { smart: $("smart").checked, intercept: false });
    chrome.storage.sync.set(settings);
    show();
  });

  // Downloads the browser is running right now can be moved to mid by hand.
  const running = await chrome.downloads.search({ state: "in_progress" });
  $("running").replaceChildren(...running.map((item) => {
    const row = document.createElement("li");
    const name = (item.filename || item.finalUrl || item.url).split(/[\\/]/).pop();
    const info = Object.assign(document.createElement("div"), { className: "info", title: item.finalUrl || item.url });
    info.append(
      Object.assign(document.createElement("div"), { className: "name", textContent: name }),
      Object.assign(document.createElement("div"), { className: "meta", textContent: `downloading in the browser${megabytes(item.totalBytes)}` }),
    );
    const button = Object.assign(document.createElement("button"), { textContent: "Move to mid" });
    button.addEventListener("click", async () => {
      button.disabled = true;
      const result = await chrome.runtime.sendMessage({ type: "mid:move", id: item.id });
      button.textContent = result.ok ? "Moved ✓" : "Kept in browser";
      $("status").textContent = result.ok ? "" : `mid: ${result.error}`;
    });
    row.append(info, button);
    return row;
  }));

  // The last downloads the browser kept: the place to notice mid should have taken one.
  const kept = await chrome.downloads.search({ state: "complete", orderBy: ["-startTime"], limit: 20 });
  const types = new Map(); // one row per file type, newest first
  for (const item of kept) {
    const name = (item.filename || "").split(/[\\/]/).pop();
    const ext = /[^.]\.([a-z0-9]{1,16})$/i.exec(name)?.[1].toLowerCase();
    if (ext && !types.has(ext) && types.size < 3) types.set(ext, name);
  }
  $("recent-title").textContent = types.size ? "Kept by the browser" : "";
  $("recent").replaceChildren(...[...types].map(([ext, name]) => {
    const row = document.createElement("li");
    const info = Object.assign(document.createElement("div"), { className: "info", title: name });
    info.append(Object.assign(document.createElement("div"), { className: "name", textContent: name }));
    const button = Object.assign(document.createElement("button"), { textContent: `Always take .${ext}` });
    button.addEventListener("click", async () => {
      button.disabled = true;
      const result = await chrome.runtime.sendMessage({ type: "mid:take-type", ext });
      button.textContent = result.ok ? "Will do ✓" : "Failed";
      $("status").textContent = result.ok ? "" : `mid: ${result.error}`;
      if (!result.ok) button.disabled = false;
    });
    row.append(info, button);
    return row;
  }));
}
render();
