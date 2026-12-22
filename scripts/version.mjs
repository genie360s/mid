#!/usr/bin/env node
// The VERSION file is the single source of truth for mid's version. This script copies it
// into every file that has to carry the number (Cargo manifests and lockfiles, package.json
// and its lockfile, the extension manifest).
//
//   node scripts/version.mjs            sync every file to VERSION
//   node scripts/version.mjs 0.2.0      set VERSION to 0.2.0, then sync
//   node scripts/version.mjs --check    exit 1 if any file disagrees (run by the install scripts and CI)
//   node scripts/version.mjs --notes    print this version's section of CHANGELOG.md (release notes)
//
// Two places need no copy at all: the desktop app takes its version from src-tauri/Cargo.toml,
// and the UI label is filled in from VERSION at build time (vite.config.js).
import { readFileSync, writeFileSync } from "node:fs";

const root = new URL("../", import.meta.url);
const read = (path) => readFileSync(new URL(path, root), "utf8");
const args = process.argv.slice(2);
const check = args.includes("--check");
const requested = args.find((arg) => !arg.startsWith("--"));

// Three plain numbers: the extension manifest accepts nothing else (no "-beta" suffixes).
const valid = (v) => /^\d+\.\d+\.\d+$/.test(v);
if (requested) {
  if (check) throw new Error("give a version or --check, not both");
  if (!valid(requested)) throw new Error(`"${requested}" is not a MAJOR.MINOR.PATCH version`);
  writeFileSync(new URL("VERSION", root), `${requested}\n`);
}
const version = read("VERSION").trim();
if (!valid(version)) throw new Error(`VERSION holds "${version}", expected MAJOR.MINOR.PATCH`);

// Every version says what is new in it: the app and the GitHub release both show that section.
const sections = read("CHANGELOG.md").replace(/\r\n/g, "\n").split(/^## /m);
const notes = sections.find((s) => s.startsWith(`${version}\n`))?.slice(version.length).trim();
if (args.includes("--notes") || check) {
  if (!notes) {
    console.error(`CHANGELOG.md has no "## ${version}" section`);
    process.exit(1);
  }
  if (!check) {
    console.log(notes);
    process.exit(0);
  }
}

// The first `version = "…"` line of a Cargo manifest is the package's own.
const cargoToml = (text) => text.replace(/^version = "[^"]*"/m, `version = "${version}"`);
// In a lockfile, only our own packages' entries.
const cargoLock = (...names) => (text) =>
  names.reduce((out, name) => out.replace(new RegExp(`(name = "${name}"\\r?\\nversion = ")[^"]*`), `$1${version}`), text);
const json = (set) => (text) => {
  const data = JSON.parse(text);
  set(data);
  return `${JSON.stringify(data, null, 2)}\n`;
};

const FILES = {
  "Cargo.toml": cargoToml,
  "Cargo.lock": cargoLock("mid-cli", "mid-core"),
  "src-tauri/Cargo.toml": cargoToml,
  "src-tauri/Cargo.lock": cargoLock("mid-app", "mid-core"),
  "package.json": json((pkg) => (pkg.version = version)),
  "package-lock.json": json((lock) => (lock.version = lock.packages[""].version = version)),
  "extension/manifest.json": json((manifest) => (manifest.version = version)),
};

// Compare ignoring line endings: a Windows checkout may hold the same text with CRLF.
const same = (a, b) => a.replace(/\r\n/g, "\n") === b.replace(/\r\n/g, "\n");
const stale = [];
for (const [path, sync] of Object.entries(FILES)) {
  const before = read(path);
  const after = sync(before);
  if (same(before, after)) continue;
  stale.push(path);
  if (!check) writeFileSync(new URL(path, root), after);
}

if (check && stale.length) {
  console.error(`out of sync with VERSION (${version}): ${stale.join(", ")}\nfix with: node scripts/version.mjs`);
  process.exit(1);
}
console.log(stale.length ? `${version}: updated ${stale.join(", ")}` : `${version}: every file agrees`);
