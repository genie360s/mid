// Persist the "intercept downloads" toggle in synced extension storage.
const box = document.getElementById("intercept");

chrome.storage.sync.get({ intercept: false }, (cfg) => {
  box.checked = cfg.intercept;
});

box.addEventListener("change", () => {
  chrome.storage.sync.set({ intercept: box.checked });
});
