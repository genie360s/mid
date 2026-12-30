import "./styles.css";
// Tree-shaken Lucide icon set (only what the UI references).
import {
  createIcons,
  Download, Plus, ShieldCheck, Link, ScanSearch, Layers, CircleArrowDown,
  CircleCheck, Film, Music, FileText, Package, FileArchive, Image, Inbox, File,
  Play, Pause, Square, OctagonX, Trash2, ListX, CalendarClock, ScrollText,
  Settings, Gauge, X, Info, ListChecks, ShieldAlert, ExternalLink, FolderOpen, FolderDown, Sparkles,
} from "lucide";
import { play, SOUND_NAMES } from "./sounds.js";
import changelog from "../../CHANGELOG.md?raw";

const ICONS = {
  Download, Plus, ShieldCheck, Link, ScanSearch, Layers, CircleArrowDown,
  CircleCheck, Film, Music, FileText, Package, FileArchive, Image, Inbox, File,
  Play, Pause, Square, OctagonX, Trash2, ListX, CalendarClock, ScrollText,
  Settings, Gauge, X, Info, ListChecks, ShieldAlert, ExternalLink, FolderOpen, FolderDown, Sparkles,
};

// Tauri API is available only inside the desktop shell; import lazily so a browser preview
// still renders (with seeded demo rows) for screenshots.
let invoke, listen;
const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
if (inTauri) {
  ({ invoke } = await import("@tauri-apps/api/core"));
  ({ listen } = await import("@tauri-apps/api/event"));
}

// Accent palettes (ui/src/styles.css). A look, not an engine setting, so it lives in this
// webview's storage; applied before anything renders.
const ACCENTS = [
  { key: "macheo", name: "Macheo", note: "sunrise", swatch: "linear-gradient(135deg,#ffb547,#ff7a45)" },
  { key: "jacaranda", name: "Jacaranda", note: "violet bloom", swatch: "linear-gradient(135deg,#c8a8ff,#9d7bff)" },
  { key: "waridi", name: "Waridi", note: "rose", swatch: "linear-gradient(135deg,#ff8fc7,#ff5fa2)" },
  { key: "cyan", name: "Cyan", note: "mid's first colour", swatch: "linear-gradient(135deg,#5eead4,#2dd4bf)" },
];
function applyAccent(key) {
  const known = ACCENTS.some((a) => a.key === key) ? key : "macheo";
  document.documentElement.dataset.accent = known;
  return known;
}
applyAccent(localStorage.getItem("mid.accent"));

const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
// Draw the icons that are new. Lucide would replace the drawn ones as well, every time, and a
// button whose icon is replaced between press and release loses the click.
const render = () => {
  createIcons({ icons: ICONS });
  $$("svg[data-lucide]").forEach((icon) => icon.removeAttribute("data-lucide"));
};
// Every string that did not originate in this file (file names, URLs, content types, error
// text — all server- or user-controlled) goes through esc() before it reaches innerHTML.
const ESCAPES = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" };
const esc = (v) => String(v ?? "").replace(/[&<>"']/g, (c) => ESCAPES[c]);

// ── Static nav definitions ────────────────────────────────────────────────────
const LIBRARY = [
  { key: "all", label: "All downloads", icon: "layers" },
  { key: "downloading", label: "Downloading", icon: "circle-arrow-down" },
  { key: "completed", label: "Completed", icon: "circle-check" },
  { key: "quarantined", label: "Quarantined", icon: "shield-alert" },
];
// Category key → icon (labels come from the backend `categories` command, with a fallback).
const CAT_ICON = {
  video: "film", audio: "music", document: "file-text", program: "package",
  compressed: "file-archive", image: "image", other: "file",
};
let CATEGORIES = [
  { key: "video", label: "Video" }, { key: "audio", label: "Music" },
  { key: "document", label: "Documents" }, { key: "program", label: "Programs" },
  { key: "compressed", label: "Compressed" }, { key: "image", label: "Images" },
  { key: "other", label: "Other" },
];

// ── State (manager is the source of truth; entries keyed by numeric id) ─────────
const entries = new Map(); // id -> DownloadEntry (backend shape)
let queues = [];
let settings = {
  default_connections: 8, max_concurrent: 4, speed_limit: 0, retries: 0, download_dir: null,
  safety: { enabled: true, scanner: null },
  capture: { mode: "smart", types: [] },
  notify: { desktop: true, sound: "kalimba", flash: true, progress: true, raise: false, started: true },
  start_at_login: true, close_to_tray: true, tray_icon: true, check_updates: true,
};
let defaultDir = "~/Downloads"; // where downloads go unless one says otherwise
let view = "all";
let selectedId = null;
const activity = []; // {t, msg}

// ── Formatting ─────────────────────────────────────────────────────────────────
function humanBytes(n) {
  if (n == null) return "—";
  const u = ["B", "KB", "MB", "GB", "TB"];
  let v = n, i = 0;
  while (v >= 1024 && i < u.length - 1) (v /= 1024), i++;
  return `${i ? v.toFixed(1) : n} ${u[i]}`;
}
const humanSpeed = (bps) => (bps > 0 ? `${humanBytes(bps)}/s` : "");
function humanEta(secs) {
  if (secs == null || !isFinite(secs)) return "";
  secs = Math.round(secs);
  const h = Math.floor(secs / 3600), m = Math.floor((secs % 3600) / 60), s = secs % 60;
  if (h) return `${h}h ${m}m`;
  if (m) return `${m}m ${s}s`;
  return `${s}s`;
}
function etaOf(e) {
  if (e.status !== "downloading" || !e.speed || !e.size) return null;
  return Math.max(0, (e.size - e.downloaded) / e.speed);
}

// ── Views ────────────────────────────────────────────────────────────────────
const isActive = (s) => s === "queued" || s === "probing" || s === "downloading";
function all() { return [...entries.values()].sort((a, b) => b.added_at - a.added_at); }
function inView(key) {
  const xs = all();
  if (key === "all") return xs;
  if (key === "downloading") return xs.filter((e) => isActive(e.status));
  if (key === "completed" || key === "quarantined") return xs.filter((e) => e.status === key);
  return xs.filter((e) => e.category === key);
}
const visible = () => inView(view);
const countFor = (key) => inView(key).length;

// ── Nav ──────────────────────────────────────────────────────────────────────
function navItemHtml(it) {
  const active = view === it.key;
  const n = countFor(it.key);
  return `<li><button data-view="${esc(it.key)}"
    class="w-full flex items-center gap-2.5 px-2 py-1.5 rounded-lg transition ${
      active ? "bg-mid-elevated text-mid-text" : "text-mid-muted hover:bg-mid-elevated/60 hover:text-mid-text"
    }">
    <i data-lucide="${it.icon}" class="w-4 h-4 ${active ? "text-mid-accent" : ""}"></i>
    <span class="flex-1 text-left truncate">${esc(it.label)}</span>
    ${n ? `<span class="text-[11px] ${active ? "text-mid-muted" : "text-mid-faint"}">${n}</span>` : ""}
  </button></li>`;
}
function renderNav() {
  if (pressing) return; // see renderRows
  $('[data-group="library"]').innerHTML = LIBRARY.map(navItemHtml).join("");
  $('[data-group="categories"]').innerHTML = CATEGORIES.map((c) =>
    navItemHtml({ key: c.key, label: c.label, icon: CAT_ICON[c.key] || "file" })).join("");
  $('[data-group="queues"]').innerHTML = queues.length
    ? queues.map((q) => `<li><button data-queue="${q.id}"
        class="w-full flex items-center gap-2.5 px-2 py-1.5 rounded-lg text-mid-muted hover:bg-mid-elevated/60 hover:text-mid-text transition">
        <i data-lucide="list-checks" class="w-4 h-4"></i>
        <span class="flex-1 text-left truncate">${esc(q.name)}</span>
        <span class="text-[11px] text-mid-faint">${q.items.length}</span></button></li>`).join("")
    : `<li class="px-2 py-1 text-[11px] text-mid-faint">No queues yet</li>`;

  $$("[data-view]").forEach((b) => b.addEventListener("click", () => { view = b.dataset.view; selectedId = null; renderAll(); }));
  $$("[data-queue]").forEach((b) => b.addEventListener("click", () => openScheduler()));
}

// ── Rows ─────────────────────────────────────────────────────────────────────
const STATUS = {
  queued: ["Queued", "text-mid-muted"], probing: ["Probing", "text-mid-muted"],
  downloading: ["Downloading", "text-mid-accent"], paused: ["Paused", "text-mid-muted"],
  completed: ["Completed", "text-mid-success"], stopped: ["Stopped", "text-mid-muted"],
  failed: ["Failed", "text-mid-danger"], quarantined: ["Quarantined", "text-mid-warn"],
};
// Why a row carries a "!" — the error, or the safety screen's reasons.
const noteOf = (e) => e.error || (e.status === "quarantined" && e.safety ? e.safety.reasons.join("; ") : "");
function barHtml(e) {
  const pct = e.size ? Math.min(100, (e.downloaded / e.size) * 100) : 0;
  if (e.status === "downloading" && !e.size) {
    return `<div class="relative h-1.5 w-full overflow-hidden rounded-full bg-mid-border">
      <div class="mid-indeterminate absolute inset-y-0 w-1/3 rounded-full bg-gradient-to-r from-mid-accent to-mid-accent2"></div></div>`;
  }
  const done = e.status === "completed";
  return `<div class="h-1.5 w-full rounded-full bg-mid-border">
    <div class="h-1.5 rounded-full bg-gradient-to-r ${done ? "from-mid-success to-mid-success" : "from-mid-accent to-mid-accent2"} transition-all" style="width:${done ? 100 : pct}%"></div></div>`;
}
/** A folder short enough to read at a glance: a long path loses its middle, never its end. */
function shortDir(dir) {
  const parts = dir.split(/[\\/]/).filter(Boolean);
  if (dir.length <= 40 || parts.length < 4) return dir;
  const slash = dir.includes("\\") ? "\\" : "/";
  return [dir.startsWith("/") ? "" : parts[0], "…", ...parts.slice(-2)].join(slash);
}
/** Where a download is, or is going: its folder, whole in the tooltip. */
function whereHtml(e) {
  const dir = e.path ? e.path.replace(/[\\/][^\\/]*$/, "") : e.output_dir;
  const verb = e.status === "completed" ? "Saved in" : "Going to";
  return `<div class="truncate text-[11px] text-mid-muted" title="${esc(e.path || dir)}&#10;from ${esc(e.url)}">${verb} ${esc(shortDir(dir))}</div>`;
}
function rowHtml(e) {
  const [label, cls] = STATUS[e.status] || [esc(e.status), "text-mid-muted"];
  const pct = e.size ? Math.min(100, (e.downloaded / e.size) * 100) : 0;
  const note = noteOf(e);
  const pctText = e.size ? `${pct.toFixed(0)}%` : "";
  const sel = e.id === selectedId;
  return `<li data-id="${e.id}" class="grid grid-cols-[minmax(0,1fr)_72px_100px_64px_84px_150px] gap-3 items-center px-4 py-2.5 border-b border-mid-border/60 cursor-default transition ${
    sel ? "bg-mid-accent/10" : "hover:bg-mid-elevated/50"
  }">
    <div class="flex items-center gap-2.5 min-w-0">
      <i data-lucide="${CAT_ICON[e.category] || "file"}" class="w-4 h-4 shrink-0 text-mid-muted"></i>
      <div class="min-w-0">
        <div class="truncate text-sm" title="${esc(e.filename)}">${esc(e.filename)}</div>
        ${e.status === "quarantined"
          ? `<div class="truncate text-[11px] text-mid-warn select-text" title="${esc(note)}">Held: ${esc(note)}</div>`
          : whereHtml(e)}
      </div>
    </div>
    <div class="text-right text-xs text-mid-muted">${humanBytes(e.size)}</div>
    <div class="text-xs ${cls}">${label}${note ? ` <span class="text-mid-faint" title="${esc(note)}">!</span>` : ""}</div>
    <div class="text-right text-xs text-mid-muted tabular-nums">${humanEta(etaOf(e))}</div>
    <div class="text-right text-xs text-mid-muted tabular-nums">${e.status === "downloading" ? humanSpeed(e.speed) : ""}</div>
    ${e.status === "quarantined"
      // A held file is waiting for a decision: offer it right in the list.
      ? `<div class="flex items-center justify-end gap-1.5">
           <button data-keep="${e.id}" class="rounded-md border border-mid-warn/50 px-2 py-1 text-[11px] text-mid-warn hover:bg-mid-warn/10" title="Release this file to its real name">Keep</button>
           <button data-discard="${e.id}" class="rounded-md border border-mid-border px-2 py-1 text-[11px] text-mid-danger hover:bg-mid-danger/10" title="Delete the held file">Delete</button>
         </div>`
      : e.status === "completed"
      // A finished file: the bar has nothing left to say, so its place goes to what comes next.
      ? `<div class="flex items-center justify-end gap-1.5">
           <button data-open="${e.id}" class="flex h-7 items-center gap-1.5 rounded-md border border-mid-accent/50 px-2.5 text-[11px] text-mid-accent hover:bg-mid-accent/10 transition" title="Open file"><i data-lucide="external-link" class="w-3.5 h-3.5"></i> Open</button>
           <button data-folder="${e.id}" class="row-btn" title="Show in folder" aria-label="Show in folder"><i data-lucide="folder-open" class="w-3.5 h-3.5"></i></button>
         </div>`
      : `<div class="flex items-center gap-2">${barHtml(e)}<span class="w-9 text-right text-[11px] text-mid-faint tabular-nums">${pctText}</span></div>`}
  </li>`;
}
// Every progress tick rebuilds the list and the sidebar. A button replaced between press and
// release loses the click, so they wait while the pointer is down.
let pressing = false;
window.addEventListener("pointerdown", () => (pressing = true));
for (const end of ["pointerup", "pointercancel"]) {
  window.addEventListener(end, () => {
    if (pressing) setTimeout(() => { pressing = false; renderAll(); }, 50); // after the click itself
  });
}
/** The selector of the row button that has the keyboard focus, to give it back after a rebuild. */
function focusedRowButton() {
  const [key, id] = Object.entries(document.activeElement?.closest("#downloads button")?.dataset ?? {})[0] ?? [];
  return key && `#downloads [data-${key}="${id}"]`;
}

function renderRows() {
  if (pressing) return;
  const focused = focusedRowButton();
  const rows = visible();
  $("#empty").classList.toggle("hidden", rows.length > 0);
  $("#downloads").innerHTML = rows.map(rowHtml).join("");
  if (focused) $(focused)?.focus();
  $$("#downloads li").forEach((li) => {
    const id = Number(li.dataset.id);
    li.addEventListener("click", () => { selectedId = id; renderAll(); });
    li.addEventListener("dblclick", () => openDetail(id));
  });
  // Row buttons act on their own row and must not also select/open it.
  $$("#downloads [data-keep]").forEach((b) => b.addEventListener("click", (ev) => { ev.stopPropagation(); keepFile(Number(b.dataset.keep), b); }));
  $$("#downloads [data-discard]").forEach((b) => b.addEventListener("click", (ev) => { ev.stopPropagation(); confirmDelete(Number(b.dataset.discard)); }));
  $$("#downloads [data-open]").forEach((b) => b.addEventListener("click", (ev) => { ev.stopPropagation(); call("open_file", { id: Number(b.dataset.open) }); }));
  $$("#downloads [data-folder]").forEach((b) => b.addEventListener("click", (ev) => { ev.stopPropagation(); call("show_in_folder", { id: Number(b.dataset.folder) }); }));
}
function renderHeader() {
  const it = [...LIBRARY, ...CATEGORIES.map((c) => ({ ...c, icon: CAT_ICON[c.key] || "file" }))].find((x) => x.key === view) || LIBRARY[0];
  $("#view-title").innerHTML = `<i data-lucide="${it.icon}" class="w-4 h-4 text-mid-accent"></i> ${esc(it.label)}`;
  const n = visible().length;
  $("#view-count").textContent = n ? `${n} item${n === 1 ? "" : "s"}` : "";
}
function renderToolbar() {
  const hasSel = selectedId != null && entries.has(selectedId);
  $$("[data-needs-sel]").forEach((b) => (b.disabled = !hasSel));
}
function renderStatus() {
  const xs = all();
  const dl = xs.filter((e) => e.status === "downloading");
  const agg = dl.reduce((s, e) => s + (e.speed || 0), 0);
  $("#stat-summary").textContent =
    `${xs.length} download${xs.length === 1 ? "" : "s"} · ${dl.length} active${agg ? " · " + humanSpeed(agg) : ""}`;
}
function renderAll() {
  renderNav(); renderHeader(); renderRows(); renderToolbar(); renderStatus(); render();
}

// ── Activity log ───────────────────────────────────────────────────────────────
function logLine(msg) {
  const t = new Date().toLocaleTimeString();
  activity.push({ t, msg });
  if (activity.length > 500) activity.shift();
  const body = $("#log-body");
  if (body) body.textContent = activity.map((a) => `${a.t}  ${a.msg}`).join("\n");
}

// ── Toast ──────────────────────────────────────────────────────────────────────
let toastTimer;
function toast(msg) {
  const t = $("#toast");
  t.textContent = msg;
  t.classList.remove("hidden");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.classList.add("hidden"), 2600);
}

// ── Modals ──────────────────────────────────────────────────────────────────────
function openModal(tplId, setup) {
  const ov = $("#overlay");
  ov.innerHTML = $(`#${tplId}`).innerHTML;
  ov.classList.remove("hidden");
  render();
  const root = ov.firstElementChild;
  $$("[data-close]", ov).forEach((b) => b.addEventListener("click", closeModal));
  ov.onclick = (e) => { if (e.target === ov) closeModal(); };
  if (setup) setup(root);
  return root;
}
function closeModal() { const ov = $("#overlay"); ov.classList.add("hidden"); ov.innerHTML = ""; ov.onclick = null; }
document.addEventListener("keydown", (e) => { if (e.key === "Escape") closeModal(); });

// ── Backend actions (no-op-safe in browser preview) ──────────────────────────────
async function call(cmd, args) {
  if (!inTauri) { toast("Runs in the mid desktop app"); return null; }
  try { return await invoke(cmd, args); }
  catch (e) { toast(`${cmd.replaceAll("_", " ")} failed: ${e}`); logLine(`ERROR ${cmd}: ${e}`); return null; }
}

async function addDownload({ url, dir, connections, filename, quality }) {
  if (!url) return;
  logLine(`add ${url}`);
  if (!inTauri) { seedDemo(url, filename); return; }
  await call("add_download", { url, dir: dir || null, connections: connections || null, filename: filename || null, quality: quality || null });
}

const act = {
  add: () => openAddUrl(),
  resume: () => selectedId != null && call("resume", { id: selectedId }).then(() => logLine(`resume #${selectedId}`)),
  pause: () => selectedId != null && call("pause", { id: selectedId }).then(() => logLine(`pause #${selectedId}`)),
  stop: () => selectedId != null && call("stop", { id: selectedId }).then(() => logLine(`stop #${selectedId}`)),
  "stop-all": () => call("stop_all", {}).then(() => logLine("stop all")),
  // From the details window; in the list these are on the row itself.
  open: () => call("open_file", { id: selectedId }),
  folder: () => call("show_in_folder", { id: selectedId }),
  delete: () => selectedId != null && confirmDelete(selectedId),
  clear: () => call("clear_completed", {}).then(() => logLine("cleared completed")),
  grabber: () => openGrabber(),
  scheduler: () => openScheduler(),
  logs: () => openLogs(),
  options: () => openOptions(),
};

/**
 * Accept a quarantined download. A file a scanner identified as malware takes a second,
 * explicit click on the same button. Returns true once the release was requested.
 */
function keepFile(id, button) {
  const e = entries.get(id);
  if (!e || e.status !== "quarantined") return false;
  const malicious = e.safety?.verdict === "malicious";
  if (malicious && !button.dataset.armed) {
    button.dataset.armed = "1";
    button.textContent = "Keep detected malware?";
    return false;
  }
  if (!inTauri) { e.status = "completed"; renderAll(); return true; } // browser preview
  call("accept", { id, force: malicious }).then((p) => p && (toast(`Released ${p}`), logLine(`accept #${id} → ${p}`)));
  return true;
}

function confirmDelete(id) {
  const e = entries.get(id);
  if (!inTauri) { entries.delete(id); if (selectedId === id) selectedId = null; renderAll(); return; }
  // Keep the file for completed downloads; delete partial data otherwise.
  const del = e && e.status !== "completed";
  call("remove", { id, deleteFiles: del }).then(() => logLine(`delete #${id}`));
}

// ── Where downloads go ──
async function showDefaultDir() {
  if (inTauri) defaultDir = (await call("default_dir")) || defaultDir;
  $("#save-to-dir").textContent = shortDir(defaultDir);
  $("#save-to").title = `Downloads are saved in ${defaultDir}. Click to change.`;
}
/** Make `Browse…` buttons in a dialog fill the field they name. */
function wireBrowse(root) {
  $$("[data-browse]", root).forEach((b) => b.addEventListener("click", async () => {
    const field = $(`#${b.dataset.browse}`, root);
    const dir = await call("pick_folder", { start: field.value.trim() || defaultDir });
    if (dir) field.value = dir;
  }));
}
async function changeDefaultDir() {
  const dir = await call("pick_folder", { start: defaultDir });
  if (!dir) return;
  await refreshSettings();
  settings.download_dir = dir;
  await call("set_settings", { settings });
  await showDefaultDir();
  logLine(`saving to ${dir}`);
}
/** The engine's settings can change behind the page: the browser popup adds file types. */
async function refreshSettings() {
  if (inTauri) settings = (await call("get_settings")) || settings;
}

// ── New versions, and what is in them ──
let update = null; // the newer version of mid, once one is found

/** The little Markdown that CHANGELOG.md uses. The text may come from the network. */
function notesHtml(text) {
  const inline = (t) => esc(t)
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\*\*(.+?)\*\*/g, "<strong>$1</strong>")
    .replace(/\*(\S.*?)\*/g, "<em>$1</em>");
  let html = "";
  let list = false;
  for (const line of text.split(/\r?\n/)) {
    const item = /^\s*[-*] (.*)/.exec(line);
    if (list !== !!item) html += (list = !!item) ? "<ul>" : "</ul>";
    if (item) html += `<li>${inline(item[1])}</li>`;
    else if (/^#+ /.test(line)) html += `<h2>${inline(line.replace(/^#+ /, ""))}</h2>`;
    else if (line.trim()) html += `<p>${inline(line)}</p>`;
  }
  return html + (list ? "</ul>" : "");
}

function openNews() {
  localStorage.setItem("mid.seen", __MID_VERSION__);
  openModal("tpl-news", (root) => {
    const show = () => {
      const versions = changelog.slice(changelog.indexOf("\n## ")).replace(/^## /gm, "## mid ");
      $(".news", root).innerHTML = update
        ? `<h2>mid ${esc(update.version)} is out <span class="font-normal text-mid-muted">(you have ${esc(__MID_VERSION__)})</span></h2>${notesHtml(update.notes)}`
        : notesHtml(versions);
      $("#n-get", root).classList.toggle("hidden", !update);
    };
    show();
    $("#n-get", root).addEventListener("click", () => call("open_update_page"));
    $("#n-check", root).addEventListener("click", async () => {
      if (!inTauri) return call("check_update");
      const status = $("#n-status", root);
      status.textContent = "Checking…";
      try {
        update = await invoke("check_update");
        status.textContent = update ? "" : `mid ${__MID_VERSION__} is the newest version.`;
        show();
      } catch (e) { status.textContent = `Could not check: ${e}`; }
    });
  });
  showNewsBar();
}

/** One line above the list: a newer mid exists, or this one is new. Gone once dismissed. */
function showNewsBar() {
  const seen = localStorage.getItem("mid.seen");
  const news = update
    ? { text: `mid ${update.version} is available`, key: "mid.skipped", value: update.version, get: true }
    : { text: `mid was updated to ${__MID_VERSION__}`, key: "mid.seen", value: __MID_VERSION__ };
  // Someone who has never used mid does not need to hear what changed in it.
  if (!update && !seen && !entries.size) localStorage.setItem("mid.seen", __MID_VERSION__);
  const bar = $("#news-bar");
  $("#version").textContent = `v${__MID_VERSION__}${update ? " · update" : ""}`;
  $("#version").classList.toggle("text-mid-accent", !!update);
  bar.classList.toggle("hidden", localStorage.getItem(news.key) === news.value);
  bar.innerHTML = `<i data-lucide="sparkles" class="w-4 h-4 text-mid-accent"></i>
    <span class="font-medium text-mid-text">${esc(news.text)}</span><span class="flex-1"></span>
    <button class="btn-ghost" data-news>See what's new</button>
    ${news.get ? `<button class="btn-primary" data-get>Download it</button>` : ""}
    <button class="modal-x" data-dismiss aria-label="Dismiss"><i data-lucide="x" class="w-4 h-4"></i></button>`;
  $("[data-news]", bar).addEventListener("click", openNews);
  $("[data-get]", bar)?.addEventListener("click", () => call("open_update_page"));
  $("[data-dismiss]", bar).addEventListener("click", () => { localStorage.setItem(news.key, news.value); bar.classList.add("hidden"); });
  render();
}

// ── Dialog openers ───────────────────────────────────────────────────────────────
function openAddUrl() {
  openModal("tpl-addurl", (root) => {
    const pre = $("#url").value.trim();
    if (pre) $("#m-url", root).value = pre;
    $("#m-conn", root).value = settings.default_connections || 8;
    $("#m-dir", root).placeholder = defaultDir;
    wireBrowse(root);
    $("[data-ok]", root).addEventListener("click", () => {
      addDownload({
        url: $("#m-url", root).value.trim(),
        dir: $("#m-dir", root).value.trim(),
        filename: $("#m-file", root).value.trim(),
        connections: Number($("#m-conn", root).value) || null,
        quality: $("#m-quality", root).value,
      });
      closeModal();
    });
  });
}

/** The "Video sites" box in Options: whether support is on, and the button to turn it on or update it. */
async function showVideoSupport(root) {
  const [state, button, note] = ["#o-video-state", "#o-video", "#o-video-note"].map((s) => $(s, root));
  const paint = (s) => {
    state.textContent = s?.installed ? "on" : "off";
    button.textContent = s?.installed ? "Update" : "Turn on";
    if (s?.missing.length) note.textContent = `Not found on this computer: ${s.missing.join("; ")}.`;
  };
  paint(inTauri ? await call("video_support") : null);
  button.addEventListener("click", async () => {
    button.disabled = true;
    state.textContent = "downloading…";
    const version = await call("install_video_support");
    if (version) { toast(`Video support is on (yt-dlp ${version})`); logLine(`yt-dlp ${version} installed`); }
    paint(inTauri ? await call("video_support") : null);
    button.disabled = false;
  });
}

// ── Connect your browser ─────────────────────────────────────────────────────────
// The browser does not let mid install its extension, so the app walks the user through the
// two steps and watches for the extension's first ping (see `browser_setup`).
let setupTimer = null;

/** "Connected to Microsoft Edge" for the ids in `connected`, or plain "Connected". */
function connectedLabel(s, ids) {
  const names = ids.map((id) => s.browsers.find((b) => b.id === id)?.name).filter(Boolean);
  return names.length ? `Connected to ${names.join(", ")}` : "Connected";
}

function pageChip(id, page) {
  return `<button class="chip" title="Copy" data-copy-id="${esc(id)}" data-page="${esc(page)}">${esc(page)}</button>`;
}

/** One browser's line in the card's setup check: where it stands and what to do next. */
function checkLine(c) {
  const page = pageChip(c.id, c.page);
  const says = {
    not_loaded: `<span class="text-mid-faint">○ Not loaded yet: do steps 1 and 2</span>`,
    turned_off: `<span class="text-mid-warn">● Turned off:</span> at ${page}, turn on Developer mode and switch mid on`,
    not_reaching: `<span class="text-mid-warn">● Loaded, but not reaching mid:</span> keep mid open, then click Reload (↻) on mid at ${page}`,
    connected: `<span class="text-mid-accent">✓ Connected</span>`,
  }[c.verdict] || esc(c.verdict);
  return `<div class="flex flex-wrap items-center gap-2"><span class="w-32 text-mid-text">${esc(c.name)}</span>${says}</div>`;
}

async function showSetupCard(force = false) {
  const s = inTauri ? await call("browser_setup") : null;
  if (!s?.supported) return;
  if (s.connected.length && !force) return;
  const card = $("#setup-card");
  const before = new Set(s.connected);
  const buttons = s.browsers.length
    ? s.browsers.map((b) => `<button class="btn-ghost" data-browser="${esc(b.id)}">${esc(b.name)}</button>`).join(" ")
    : `<span class="text-mid-faint">No Chrome, Edge or Brave found on this computer.</span>`;
  card.innerHTML = `
    <div class="flex items-center gap-2 text-sm font-medium">
      <i data-lucide="link" class="w-4 h-4 text-mid-accent"></i> Connect your browser
      <span class="flex-1"></span>
      <span id="setup-state" class="text-xs font-normal text-mid-muted">${s.connected.length ? `<span class="text-mid-accent">✓ ${esc(connectedLabel(s, s.connected))}</span>` : "○ waiting for the extension"}</span>
      <button class="modal-x" data-setup-close aria-label="Hide"><i data-lucide="x" class="w-4 h-4"></i></button>
    </div>
    <ol class="mt-2 space-y-2 text-mid-muted">
      <li class="flex flex-wrap items-center gap-2"><span>1. Open your browser's extensions page and turn on Developer mode</span> ${buttons}</li>
      <li id="setup-paste" class="hidden pl-4 text-mid-text"></li>
      <li class="flex flex-wrap items-center gap-2"><span>2. Drag the extension folder onto that page</span>
        <button class="btn-ghost" data-show-folder ${s.extension_dir ? "" : "disabled"}>Show extension folder</button></li>
    </ol>
    <div id="setup-check" class="mt-3 pt-3 border-t border-mid-border space-y-1.5 text-mid-muted"></div>`;
  card.classList.remove("hidden");
  render();
  // Browsers may refuse their internal pages when asked from outside (Edge opens a new tab), so
  // the app also copies the address; every address shown is a chip that copies it again.
  const names = Object.fromEntries(s.browsers.map((b) => [b.id, b.name]));
  $$("[data-browser]", card).forEach((b) => b.addEventListener("click", async () => {
    const page = await call("open_extensions_page", { id: b.dataset.browser });
    if (!page) return;
    const hint = $("#setup-paste", card);
    hint.innerHTML = `Copied ${pageChip(b.dataset.browser, page)}. If ${esc(names[b.dataset.browser])} opened a blank tab, click its address bar, press Ctrl+V, then Enter.`;
    hint.classList.remove("hidden");
  }));
  card.onclick = async (e) => { // one handler for every chip, including ones the poll redraws
    const chip = e.target.closest("[data-copy-id]");
    if (!chip || !(await call("copy_extensions_page", { id: chip.dataset.copyId }))) return;
    chip.textContent = "Copied ✓";
    setTimeout(() => { chip.textContent = chip.dataset.page; }, 1500);
  };
  $("[data-show-folder]", card).addEventListener("click", () => call("show_extension_folder"));
  const hide = () => { clearInterval(setupTimer); card.classList.add("hidden"); };
  $("[data-setup-close]", card).addEventListener("click", hide);

  clearInterval(setupTimer);
  // ponytail: polls every 2 s while the card is open; push an event instead if it ever matters.
  let shown = "";
  const showCheck = (checks) => { // redraw only on change: keeps a chip's "Copied" and focus
    const html = (checks || []).map(checkLine).join("");
    if (html !== shown) $("#setup-check", card).innerHTML = shown = html;
  };
  showCheck(await call("check_setup"));
  setupTimer = setInterval(async () => {
    const [now, checks] = await Promise.all([call("browser_setup"), call("check_setup")]);
    showCheck(checks);
    const fresh = (now?.connected || []).filter((id) => !before.has(id));
    if (!fresh.length) return;
    clearInterval(setupTimer);
    $("#setup-state", card).innerHTML = `<span class="text-mid-accent">✓ ${esc(connectedLabel(now, fresh))}</span>`;
    logLine(`browser extension: ${connectedLabel(now, fresh).toLowerCase()}`);
    setTimeout(hide, 3000);
  }, 2000);
}

/** The "Browser extension" row in Options: status, and a way back to the card. */
async function showExtensionStatus(root) {
  const s = inTauri ? await call("browser_setup") : null;
  if (!s?.supported) return;
  $("#o-ext-box", root).classList.remove("hidden");
  $("#o-ext-state", root).textContent = s.connected.length ? connectedLabel(s, s.connected).toLowerCase() : "not connected";
  $("#o-ext", root).textContent = s.connected.length ? "Set up again" : "Set up";
  $("#o-ext", root).addEventListener("click", () => { closeModal(); showSetupCard(true); });
}

/** The switches in Options that are one checkbox each: [element, read, write]. */
const SWITCHES = [
  ["#o-login", (s) => s.start_at_login, (s, on) => (s.start_at_login = on)],
  ["#o-updates", (s) => s.check_updates, (s, on) => (s.check_updates = on)],
  ["#o-tray", (s) => s.close_to_tray, (s, on) => (s.close_to_tray = on)],
  ["#o-tray-icon", (s) => s.tray_icon, (s, on) => (s.tray_icon = on)],
  ...["desktop", "flash", "raise", "progress", "started"].map((k) =>
    [`#o-n-${k}`, (s) => s.notify[k], (s, on) => (s.notify[k] = on)]),
];
const typesIn = (text) => text.split(/[\s,;]+/).filter(Boolean);

async function openOptions() {
  await refreshSettings();
  const typesBefore = settings.capture.types;
  openModal("tpl-options", (root) => {
    wireBrowse(root);
    // Say what happens on this system.
    if (!navigator.userAgent.includes("Windows")) $$("[data-windows]", root).forEach((el) => el.remove());
    if (navigator.userAgent.includes("Mac")) {
      $("#o-n-flash-text", root).textContent = "Bounce mid in the Dock";
      $("#o-tray-icon-text", root).textContent = "Show mid's icon in the menu bar";
      $("#o-n-progress-text", root).textContent = "Show progress on mid's Dock icon";
    }
    for (const [box, read] of SWITCHES) $(box, root).checked = read(settings);
    const sound = $("#o-n-sound", root);
    sound.innerHTML = [["none", "No sound"], ...SOUND_NAMES].map(([key, name]) => `<option value="${key}">${name}</option>`).join("");
    sound.value = settings.notify.sound;
    if (!sound.value) sound.value = "none"; // a sound this version does not have
    sound.addEventListener("change", () => play(sound.value));
    const readSwitches = (into) => {
      for (const [box, , write] of SWITCHES) write(into, $(box, root).checked);
      into.notify.sound = sound.value;
      return into;
    };
    $("#o-n-try", root).addEventListener("click", () => {
      if (inTauri) call("try_notification", { prefs: readSwitches(structuredClone(settings)).notify });
      else play(sound.value);
    });
    $("#o-c-mode", root).value = settings.capture.mode;
    $("#o-c-types", root).value = typesBefore.join(", ");
    $("#o-conn", root).value = settings.default_connections;
    $("#o-max", root).value = settings.max_concurrent;
    $("#o-speed", root).value = Math.round((settings.speed_limit || 0) / 1024);
    $("#o-retry", root).value = settings.retries;
    $("#o-dir", root).value = settings.download_dir || "";
    $("#o-dir", root).placeholder = defaultDir;
    $("#o-screen", root).checked = settings.safety?.enabled ?? true;
    // Colour applies the moment it is picked: it is a look, so Cancel does not undo it.
    const accents = $("#o-accent", root);
    const paintAccents = () => {
      const current = document.documentElement.dataset.accent;
      accents.innerHTML = ACCENTS.map((a) => `<button type="button" data-accent="${a.key}" aria-pressed="${a.key === current}"
          class="flex-1 flex items-center gap-2 px-3 py-2 rounded-lg border text-left text-xs ${a.key === current ? "border-mid-accent bg-mid-elevated" : "border-mid-border hover:border-mid-accent/60"}">
          <span class="w-5 h-5 rounded-full shrink-0" style="background:${a.swatch}"></span>
          <span><span class="block text-mid-text">${a.name}</span><span class="block text-mid-faint">${a.note}</span></span></button>`).join("");
      $$("[data-accent]", accents).forEach((b) => b.addEventListener("click", () => {
        localStorage.setItem("mid.accent", applyAccent(b.dataset.accent));
        paintAccents();
      }));
    };
    paintAccents();
    showVideoSupport(root);
    showExtensionStatus(root);
    $("#o-trusted", root).value = (settings.safety?.trusted_hosts || []).join(", ");
    $("#o-scanner", root).value = settings.safety?.scanner?.program || "";
    $("#o-scanner-args", root).value = (settings.safety?.scanner?.args || []).join(" ");
    $("[data-ok]", root).addEventListener("click", async () => {
      // Start from the engine's current settings, so what changed meanwhile survives: a file
      // type added from the browser popup while this dialog was open is kept.
      await refreshSettings();
      const added = settings.capture.types.filter((t) => !typesBefore.includes(t));
      const next = {
        ...readSwitches(structuredClone(settings)),
        capture: { mode: $("#o-c-mode", root).value, types: [...typesIn($("#o-c-types", root).value), ...added] },
        default_connections: Number($("#o-conn", root).value) || 8,
        max_concurrent: Number($("#o-max", root).value) || 4,
        speed_limit: (Number($("#o-speed", root).value) || 0) * 1024,
        retries: Number($("#o-retry", root).value) || 0,
        download_dir: $("#o-dir", root).value.trim() || null,
        safety: {
          trusted_hosts: $("#o-trusted", root).value.split(/[\s,]+/).filter(Boolean),
          enabled: $("#o-screen", root).checked,
          scanner: $("#o-scanner", root).value.trim()
            ? { program: $("#o-scanner", root).value.trim(), args: $("#o-scanner-args", root).value.trim().split(/\s+/).filter(Boolean) }
            : null,
        },
      };
      settings = next;
      syncSpeedSelect();
      await call("set_settings", { settings: next });
      await showDefaultDir();
      logLine("settings saved");
      toast("Options saved");
      closeModal();
    });
  });
}

function openScheduler() {
  openModal("tpl-scheduler", (root) => {
    const list = $("#q-list", root);
    const paint = () => {
      list.innerHTML = queues.length
        ? queues.map((q) => `<li class="flex items-center gap-2 px-3 py-2 rounded-lg border border-mid-border bg-mid-elevated">
            <i data-lucide="list-checks" class="w-4 h-4 text-mid-accent"></i>
            <span class="flex-1 truncate">${esc(q.name)}</span>
            <span class="text-[11px] text-mid-faint">${q.items.length} items</span>
            <button data-rm="${q.id}" class="text-mid-faint hover:text-mid-danger"><i data-lucide="trash-2" class="w-3.5 h-3.5"></i></button></li>`).join("")
        : `<li class="text-xs text-mid-faint">No queues yet.</li>`;
      render();
      $$("[data-rm]", list).forEach((b) => b.addEventListener("click", async () => {
        const id = Number(b.dataset.rm);
        if (inTauri) await call("remove_queue", { id });
        queues = queues.filter((q) => q.id !== id);
        logLine(`remove queue #${id}`); renderNav(); render(); paint();
      }));
    };
    paint();
    $("[data-add-queue]", root).addEventListener("click", async () => {
      const name = $("#q-name", root).value.trim();
      if (!name) return;
      let q;
      if (inTauri) q = await call("create_queue", { name });
      if (!q) q = { id: (queues.at(-1)?.id || 0) + 1, name, items: [] };
      queues.push(q); $("#q-name", root).value = "";
      logLine(`create queue ${name}`); renderNav(); paint();
    });
  });
}

function openGrabber() {
  openModal("tpl-grabber", (root) => {
    const pre = $("#url").value.trim();
    if (pre) $("#g-url", root).value = pre;
    const info = $("#g-info", root);
    let timer;
    $("#g-url", root).addEventListener("input", (ev) => {
      clearTimeout(timer);
      const url = ev.target.value.trim();
      if (!url || !inTauri) { info.textContent = inTauri ? "" : "Detection runs in the desktop app."; return; }
      timer = setTimeout(async () => {
        info.textContent = "Probing…";
        const r = await call("probe", { url });
        if (r) info.textContent = `${r.filename} · ${r.kind}${r.size ? " · " + humanBytes(r.size) : ""}`;
      }, 400);
    });
    $("[data-ok]", root).addEventListener("click", async () => {
      const url = $("#g-url", root).value.trim();
      if (!url) return;
      logLine(`grab ${url}`);
      if (!inTauri) { toast("Runs in the mid desktop app"); closeModal(); return; }
      toast("Grabbing stream…");
      const path = await call("grab", { url, dir: null });
      if (path) { toast(`Saved ${path}`); logLine(`grabbed → ${path}`); }
      closeModal();
    });
  });
}

function openLogs() {
  openModal("tpl-logs", (root) => {
    $("#log-body", root).textContent = activity.map((a) => `${a.t}  ${a.msg}`).join("\n") || "(no activity yet)";
    $("[data-clear-log]", root).addEventListener("click", () => { activity.length = 0; $("#log-body", root).textContent = "(cleared)"; });
  });
}

function openDetail(id) {
  const e = entries.get(id);
  if (!e) return;
  selectedId = id;
  openModal("tpl-detail", (root) => {
    $("#d-title", root).textContent = e.filename;
    const [label] = STATUS[e.status] || [e.status];
    const rows = [
      ["URL", e.url], ["Status", label], ["Category", e.category],
      ["Type", e.content_type || "—"], ["Size", humanBytes(e.size)],
      ["Downloaded", humanBytes(e.downloaded)], ["Connections", e.connections],
      ["Speed", e.status === "downloading" ? humanSpeed(e.speed) : "—"],
      ["Time left", humanEta(etaOf(e)) || "—"], ["Resumable", e.resumable ? "yes" : "no"],
      ["Saved to", e.path || e.output_dir || "—"], ["Error", e.error || "—"],
      ["Safety", safetyText(e)],
    ];
    $("#d-grid", root).innerHTML = rows.map(([k, v]) =>
      `<span class="text-mid-faint">${k}</span><span class="truncate select-text" title="${esc(v)}">${esc(v)}</span>`).join("");
    $("#d-bar", root).innerHTML = barHtml(e);
    const held = e.status === "quarantined";
    $("#d-held", root).classList.toggle("hidden", !held);
    $("#d-held-why", root).textContent = held ? (e.safety?.reasons || []).join(" · ") : "";
    $('[data-d="accept"]', root).classList.toggle("hidden", !held);
    const done = e.status === "completed";
    $('[data-d="open"]', root).classList.toggle("hidden", !done);
    for (const a of ["resume", "pause", "stop"]) $(`[data-d="${a}"]`, root).classList.toggle("hidden", done || held);
    $$("[data-d]", root).forEach((b) => b.addEventListener("click", () => {
      const a = b.dataset.d;
      if (a === "delete") { confirmDelete(id); closeModal(); return; }
      if (a === "accept") {
        if (keepFile(id, b)) closeModal();
        return;
      }
      act[a]();
      closeModal();
    }));
  });
}

function safetyText(e) {
  const s = e.safety;
  if (!s) return "—";
  if (s.verdict !== "clean") return `${s.verdict}: ${s.reasons.join("; ")}`;
  return s.cleared_by.length ? `clean (checked by ${s.cleared_by.join(", ")})` : "clean";
}

// ── Inline detect/download bar ───────────────────────────────────────────────────
async function detect() {
  const url = $("#url").value.trim();
  if (!url) return;
  const card = $("#detect-card");
  if (!inTauri) { card.classList.remove("hidden"); card.textContent = "Detection runs in the mid desktop app."; return; }
  card.classList.remove("hidden"); card.textContent = "Probing…";
  const info = await call("probe", { url });
  if (!info) { card.textContent = "Could not detect."; return; }
  card.innerHTML = `
    <div class="flex items-center gap-2 mb-2 text-mid-text">
      <i data-lucide="scan-search" class="w-4 h-4 text-mid-accent"></i>
      <span class="font-medium">${esc(info.filename)}</span>
      <span class="ml-auto text-[11px] text-mid-faint">${info.downloadable ? "downloadable" : "not a direct download"}</span>
    </div>
    <div class="grid grid-cols-[80px_1fr] gap-y-1 text-mid-muted">
      <span class="text-mid-faint">type</span><span>${esc(info.content_type ?? "?")} · ${esc(info.kind)}</span>
      <span class="text-mid-faint">size</span><span>${humanBytes(info.size)}</span>
      <span class="text-mid-faint">resume</span><span>${info.resumable ? "supported — segmented" : "single stream"}</span>
    </div>`;
  render();
}

// ── Demo seeding (browser preview only) ──────────────────────────────────────────
let demoSeq = 1000;
function seedDemo(url, filename) {
  const id = ++demoSeq;
  const name = filename || (url.split("/").pop() || "download");
  entries.set(id, {
    id, url, filename: name, category: "other", content_type: null, size: 1024 * 1024 * 42,
    downloaded: 0, resumable: true, status: "downloading", speed: 1024 * 900, connections: 8,
    output_dir: "~/Downloads", filename_override: null, path: null, error: null,
    added_at: Math.floor(Date.now() / 1000), finished_at: null, safety: null,
  });
  renderAll();
}
function seedInitialDemo() {
  const now = Math.floor(Date.now() / 1000);
  const mk = (id, filename, category, size, downloaded, status, speed) => ({
    id, url: `https://example.com/${filename}`, filename, category, content_type: null,
    size, downloaded, resumable: true, status, speed, connections: 8,
    output_dir: "~/Downloads", filename_override: null, path: status === "completed" ? `~/Downloads/${filename}` : null,
    error: null, added_at: now - id, finished_at: null, safety: null,
  });
  [
    mk(1, "ubuntu-24.04.iso", "program", 5_000_000_000, 2_300_000_000, "downloading", 8_400_000),
    mk(2, "lecture-04.mp4", "video", 740_000_000, 740_000_000, "completed", 0),
    mk(3, "dataset.zip", "compressed", 1_200_000_000, 410_000_000, "paused", 0),
    mk(4, "paper.pdf", "document", 3_400_000, 0, "queued", 0),
    { ...mk(5, "invoice.pdf.exe", "program", 2_100_000, 2_100_000, "quarantined", 0),
      path: "~/Downloads/invoice.pdf.exe.quarantined",
      safety: { verdict: "suspicious", cleared_by: [], reasons: ["double extension hides the real file type",
        "this file type can run code and no malware scanner was available to check it"] } },
  ].forEach((e) => entries.set(e.id, e));
}

// ── Speed limit control ──────────────────────────────────────────────────────────
function syncSpeedSelect() {
  const sel = $("#speed-limit");
  const v = String(settings.speed_limit || 0);
  sel.value = [...sel.options].some((o) => o.value === v) ? v : "0";
}

// ── Event wiring ────────────────────────────────────────────────────────────────
$$("[data-act]").forEach((b) => b.addEventListener("click", () => act[b.dataset.act]?.()));
$("#detect").addEventListener("click", detect);
$("#download").addEventListener("click", () => addDownload({ url: $("#url").value.trim(), connections: settings.default_connections }));
$("#new-download").addEventListener("click", openAddUrl);
$("#url").addEventListener("keydown", (e) => { if (e.key === "Enter") addDownload({ url: $("#url").value.trim(), connections: settings.default_connections }); });
$("#speed-limit").addEventListener("change", async (e) => {
  const rate = Number(e.target.value) || 0;
  settings.speed_limit = rate;
  await call("set_speed_limit", { bytesPerSec: rate });
  logLine(`speed limit ${rate ? humanSpeed(rate) : "unlimited"}`);
});

$("#save-to").addEventListener("click", changeDefaultDir);

$("#version").addEventListener("click", openNews);

// ── Boot ──────────────────────────────────────────────────────────────────────
async function boot() {
  if (inTauri) {
    const [list, cats, s, qs] = await Promise.all([
      call("list_downloads", {}), call("categories", {}), call("get_settings", {}), call("list_queues", {}),
    ]);
    (list || []).forEach((e) => entries.set(e.id, e));
    if (cats && cats.length) CATEGORIES = cats;
    if (s) settings = s;
    if (qs) queues = qs;
    syncSpeedSelect();
    await listen("download:changed", (ev) => {
      const e = ev.payload;
      const prev = entries.get(e.id);
      entries.set(e.id, e);
      if (!prev || prev.status !== e.status) {
        logLine(`#${e.id} ${e.filename} → ${e.status}`);
        if (e.status === "quarantined") toast(`Quarantined: ${e.filename} — open it to review`);
      }
      if (e.id === selectedId || view !== "all") renderAll(); else { renderRows(); renderStatus(); renderNav(); render(); }
    });
    await listen("notice", (ev) => play(ev.payload.sound));
    await listen("update", (ev) => { update = ev.payload; showNewsBar(); });
    await listen("problem", (ev) => { toast(ev.payload); logLine(`ERROR ${ev.payload}`); });
    await listen("download:removed", (ev) => {
      entries.delete(ev.payload);
      if (selectedId === ev.payload) selectedId = null;
      renderAll();
    });
  } else {
    seedInitialDemo();
    syncSpeedSelect();
  }
  renderAll();
  showDefaultDir();
  if (inTauri) update = await call("known_update");
  showNewsBar();
  showSetupCard();
}
boot();
