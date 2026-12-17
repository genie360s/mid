#!/bin/sh
# Build, test and install mid on macOS or Linux. (Windows: scripts/install.ps1.)
#
#   scripts/install.sh                 test everything, build, install `mid`, register browsers
#   scripts/install.sh --check         run every check and stop (what CI runs)
#   scripts/install.sh --service       also start `mid daemon` at login
#   scripts/install.sh --app           also build the desktop app bundle
#
# Options: --prefix DIR (default ~/.local; installs DIR/bin/mid), --skip-tests, --no-browser.
set -eu

PREFIX="${HOME}/.local"
CHECK_ONLY=0 SKIP_TESTS=0 SERVICE=0 APP=0 BROWSER=1
while [ $# -gt 0 ]; do
  case "$1" in
    --prefix) PREFIX="$2"; shift ;;
    --check) CHECK_ONLY=1 ;;
    --skip-tests) SKIP_TESTS=1 ;;
    --service) SERVICE=1 ;;
    --app) APP=1 ;;
    --no-browser) BROWSER=0 ;;
    -h|--help) sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown option: $1 (try --help)" >&2; exit 2 ;;
  esac
  shift
done

step() { printf '\n\033[1;36m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33mwarning:\033[0m %s\n' "$*" >&2; }
die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

cd "$(dirname "$0")/.."

# ---- platform ----
case "$(uname -s)" in
  Darwin) OS=macos ;;
  Linux) OS=linux ;;
  MINGW*|MSYS*|CYGWIN*) die "on Windows run: powershell -ExecutionPolicy Bypass -File scripts\\install.ps1" ;;
  *) die "unsupported platform: $(uname -s)" ;;
esac
step "mid installer — ${OS} $(uname -m)"

# ---- prerequisites ----
have cargo || die "Rust is required: https://rustup.rs"
NODE=0
if have node && have npm; then NODE=1; else warn "Node.js not found: skipping the UI build and extension tests"; fi
if [ "$APP" = 1 ]; then
  [ "$NODE" = 1 ] || die "--app needs Node.js 20+ (https://nodejs.org)"
  if [ "$OS" = linux ] && ! pkg-config --exists webkit2gtk-4.1 2>/dev/null; then
    die "--app needs the WebKitGTK development files, e.g. on Debian/Ubuntu:
  sudo apt-get install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev build-essential"
  fi
fi

# ---- checks ----
if [ "$SKIP_TESTS" = 0 ]; then
  if cargo fmt --version >/dev/null 2>&1; then
    step "format check"
    cargo fmt --all --check
    cargo fmt --manifest-path src-tauri/Cargo.toml --check
  else
    warn "rustfmt not installed: skipping the format check"
  fi
  if cargo clippy --version >/dev/null 2>&1; then
    step "lint (clippy, warnings are errors)"
    cargo clippy --workspace --all-targets --locked -- -D warnings
  else
    warn "clippy not installed: skipping the lint"
  fi
  step "engine + CLI tests"
  cargo test --workspace --locked
  if [ "$NODE" = 1 ]; then
    step "version sync"
    node scripts/version.mjs --check
    step "browser extension tests"
    node --test tests/extension/unit.test.mjs
    step "UI build"
    npm ci --no-audit --no-fund
    npm run build
  fi
fi
if [ "$CHECK_ONLY" = 1 ]; then
  step "all checks passed"
  exit 0
fi

# ---- build + install ----
step "release build"
cargo build --release --locked -p mid-cli
mkdir -p "${PREFIX}/bin"
# Replace the file rather than writing into it: a running daemon keeps the old one open.
cp target/release/mid "${PREFIX}/bin/mid.new"
mv -f "${PREFIX}/bin/mid.new" "${PREFIX}/bin/mid"
MID="${PREFIX}/bin/mid"
step "installed $("$MID" --version) to ${MID}"
case ":${PATH}:" in
  *":${PREFIX}/bin:"*) ;;
  *) warn "${PREFIX}/bin is not on your PATH; add:  export PATH=\"${PREFIX}/bin:\$PATH\"" ;;
esac

if [ "$BROWSER" = 1 ]; then
  step "browser integration"
  "$MID" browser install || warn "no browser registered; run \`mid browser install\` after installing Chrome or Edge"
fi
if [ "$SERVICE" = 1 ]; then
  step "background service"
  "$MID" service install
fi
if [ "$APP" = 1 ]; then
  step "desktop app bundle"
  [ -d node_modules ] || npm ci --no-audit --no-fund
  npm run tauri build
  echo "bundles: src-tauri/target/release/bundle/"
fi

step "done"
echo "  mid get <url>            download from the terminal"
echo "  mid daemon --detach      run in the background (browser extension + CLI)"
echo "  load extension/ in chrome://extensions or edge://extensions (Developer mode → Load unpacked)"
