// mid — toolbar popup: the media found on the current tab, each with a Download button.
const $ = (id) => document.getElementById(id);
const megabytes = (bytes) => (bytes ? ` · ${(bytes / 1048576).toFixed(1)} MB` : "");

/** Send one URL to mid and report the outcome on `button` and in the status line. */
async function download(button, url, referrer) {
  button.disabled = true;
  const result = await chrome.runtime.sendMessage({ type: "mid:send", url, referrer });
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
  if (!state.items.length) {
    const empty = Object.assign(document.createElement("li"), { className: "empty" });
    empty.textContent = state.unsupported
      ? "This site streams signed, split audio and video chunks (as YouTube does). mid cannot download it."
      : "No video, audio or stream seen on this page yet. Start playback and open this again.";
    $("items").append(empty);
  }
  $("page").addEventListener("click", () => download($("page"), tab.url));
}
render();
