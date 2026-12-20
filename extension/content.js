// mid — on-page "Download with mid" button (runs in every page and frame).
//
// A small button is shown over a video or audio player, or a large picture, while the pointer
// is on it. For a picture it downloads that picture; for a player it asks the service worker
// what media this tab has loaded and sends the choice to mid. All
// UI lives in a shadow root so page styles cannot change it and it cannot change the page.
(() => {
  if (window.__midButton) return;
  window.__midButton = true;

  const host = document.createElement("div");
  host.id = "mid-download-host";
  host.style.cssText = "position:fixed;z-index:2147483647;top:0;left:0;display:none";
  // Closed, and clicks must be real (isTrusted): the page itself must not be able to press
  // the button and make mid download something the user never asked for.
  const root = host.attachShadow({ mode: "closed" });
  root.innerHTML = `<style>
    .box{font:12px/1.3 ui-monospace,Menlo,monospace;color:#e7e9ec;background:#131519;border:1px solid #ff7a45;border-radius:8px;box-shadow:0 6px 20px rgba(0,0,0,.5);min-width:150px;max-width:320px;overflow:hidden}
    button{all:unset;display:block;box-sizing:border-box;width:100%;padding:6px 10px;cursor:pointer;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
    button:hover{background:#1a1d23}
    .main{color:#0b0c0e;background:linear-gradient(135deg,#ffb547,#ff7a45);font-weight:600}
    .main:hover{background:#ffb547}
    .note{padding:6px 10px;color:#868d99;white-space:normal}
  </style><div class="box"><button class="main">⬇ Download with mid</button><div class="list"></div></div>`;
  const main = root.querySelector(".main");
  const list = root.querySelector(".list");
  let player = null;
  let hideTimer = 0;

  const size = (bytes) => (bytes ? ` · ${(bytes / 1048576).toFixed(1)} MB` : "");
  const note = (text) => {
    list.replaceChildren(Object.assign(document.createElement("div"), { className: "note", textContent: text }));
  };
  const ask = (message) => chrome.runtime.sendMessage(message).catch(() => null);

  async function send(url, quality) {
    const result = await ask({ type: "mid:send", url, referrer: location.href, quality });
    note(result?.ok ? "Sent to mid ✓" : `mid: ${result?.error || "extension was reloaded — refresh the page"}`);
  }

  const FORMATS = [
    ["4k", "MP4 · 4K"], ["1080", "MP4 · 1080p"], ["720", "MP4 · 720p"], ["360", "MP4 · 360p"],
    ["mp3", "MP3 · sound only"], ["wav", "WAV · sound only"], ["flac", "FLAC · sound only"],
  ];

  /** List `choices` ({ label, title?, pick }) under the button. */
  function rows(choices) {
    list.replaceChildren(...choices.map(({ label, title, pick }) => {
      const row = document.createElement("button");
      row.textContent = label;
      row.title = title || "";
      row.addEventListener("click", (event) => event.isTrusted && pick());
      return row;
    }));
  }

  async function choose() {
    if (player?.tagName === "IMG") {
      // A picture is its own download: the best version the page loaded for it.
      const src = player.currentSrc || player.src || "";
      return /^https?:/i.test(src) ? send(src) : note("This picture is embedded in the page and has no address to download.");
    }
    const state = (await ask({ type: "mid:list" })) || { items: [], videoPage: false };
    const items = [...state.items];
    // The element's own address counts too when it is a plain file (not a blob: player).
    const own = player?.currentSrc || "";
    if (/^https?:/i.test(own) && !items.some((item) => item.url === own)) {
      items.unshift({ url: own, kind: player.tagName === "AUDIO" ? "audio" : "video", name: own.split("/").pop().split("?")[0], bytes: null });
    }
    if (!items.length && state.videoPage) {
      // No file behind this player (YouTube): mid works from the page's address.
      return rows(FORMATS.map(([quality, label]) => ({ label, pick: () => send(location.href, quality) })));
    }
    if (items.length === 1) return send(items[0].url);
    if (!items.length) return note("Nothing downloadable seen yet — start playback, then try again.");
    rows(items.map((item) => ({ label: `${item.kind} · ${item.name}${size(item.bytes)}`, title: item.url, pick: () => send(item.url) })));
  }
  main.addEventListener("click", (event) => {
    event.stopPropagation();
    if (event.isTrusted) choose();
  });

  function show(element) {
    const box = element.getBoundingClientRect();
    // Too small to be the main player — or, for pictures, an icon or thumbnail.
    const least = element.tagName === "IMG" ? [200, 200] : [120, 40];
    if (box.width < least[0] || box.height < least[1]) return;
    clearTimeout(hideTimer);
    if (player !== element) list.replaceChildren();
    player = element;
    if (!host.isConnected) document.documentElement.append(host);
    host.style.display = "block";
    host.style.transform = `translate(${Math.max(4, box.right - 190)}px, ${Math.max(4, box.top + 8)}px)`;
  }
  const hideSoon = () => {
    clearTimeout(hideTimer);
    hideTimer = setTimeout(() => (host.style.display = "none"), 900);
  };
  host.addEventListener("mouseenter", () => clearTimeout(hideTimer));
  host.addEventListener("mouseleave", hideSoon);

  // The popup asks the top frame which pictures the page is showing: the large ones, biggest
  // first. (What is displayed is the reliable source; response headers often carry no size.)
  if (window === window.top) {
    chrome.runtime.onMessage.addListener((message, _sender, respond) => {
      if (message.type !== "mid:images") return;
      const seen = new Set();
      respond([...document.images]
        .map((img) => ({ url: img.currentSrc || img.src, width: img.naturalWidth, height: img.naturalHeight }))
        .filter((i) => i.width >= 200 && i.height >= 200 && /^https?:/i.test(i.url) && !seen.has(i.url) && seen.add(i.url))
        .sort((a, b) => b.width * b.height - a.width * a.height)
        .slice(0, 60));
    });
  }

  // One pair of listeners for the whole document covers players added later, too.
  const playerAt = (event) => event.target instanceof Element && event.target.closest("video, audio, img");
  document.addEventListener("mouseover", (event) => {
    const element = playerAt(event);
    if (element) show(element);
  }, true);
  document.addEventListener("mouseout", (event) => {
    if (playerAt(event)) hideSoon();
  }, true);
})();
