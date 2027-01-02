#!/usr/bin/env bash
# Idempotent, non-interactive environment setup for Caladrius cloud VMs (Ubuntu Linux).
# Installs:
#   1. Pinned Rust toolchain, clippy, rustfmt, and wasm32 target (from rust-toolchain.toml)
#   2. Prebuilt wasm-bindgen-cli matching the exact wasm-bindgen version in Cargo.lock
#   3. Headless Vulkan driver (mesa-vulkan-drivers) for offscreen UI PNG snapshots
#   4. R (>= 4.4/4.5 via CRAN apt repo) + all oracle R packages as precompiled p3m.dev binaries

set -euo pipefail

export DEBIAN_FRONTEND=noninteractive

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CARGO_BIN="${CARGO_HOME:-$HOME/.cargo}/bin"
mkdir -p "$CARGO_BIN"

# 1. Rust toolchain (reads channel, components, targets from rust-toolchain.toml)
echo "==> Installing Rust toolchain from rust-toolchain.toml"
(cd "$REPO_ROOT" && rustup toolchain install --no-self-update)

# 2. Prebuilt wasm-bindgen-cli matching Cargo.lock (seconds vs minutes of cargo install)
WBG_VERSION="$(awk '
  /^name = "wasm-bindgen"$/ { found = 1; next }
  found && /^version = "/ { gsub(/^version = "|"$/, ""); print; exit }
' "$REPO_ROOT/Cargo.lock")"

if [ -n "$WBG_VERSION" ]; then
  CURRENT_WBG="$(wasm-bindgen --version 2>/dev/null | awk '{print $2}' || true)"
  if [ "$CURRENT_WBG" != "$WBG_VERSION" ]; then
    ARCH="$(uname -m)"
    case "$ARCH" in
      x86_64)  WBG_TARGET="x86_64-unknown-linux-musl" ;;
      aarch64) WBG_TARGET="aarch64-unknown-linux-gnu" ;;
      *)       WBG_TARGET="" ;;
    esac
    if [ -n "$WBG_TARGET" ]; then
      echo "==> Installing prebuilt wasm-bindgen $WBG_VERSION ($WBG_TARGET)"
      TMP_DIR="$(mktemp -d)"
      trap 'rm -rf "$TMP_DIR"' EXIT
      curl -fsSL \
        "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/${WBG_VERSION}/wasm-bindgen-${WBG_VERSION}-${WBG_TARGET}.tar.gz" \
        -o "$TMP_DIR/wbg.tar.gz"
      tar -xzf "$TMP_DIR/wbg.tar.gz" -C "$TMP_DIR"
      install -m 0755 "$TMP_DIR/wasm-bindgen-${WBG_VERSION}-${WBG_TARGET}/wasm-bindgen" "$CARGO_BIN/wasm-bindgen"
      rm -rf "$TMP_DIR"
      trap - EXIT
    else
      echo "==> Unsupported arch $ARCH for prebuilt wasm-bindgen; installing via cargo"
      cargo install --locked --version "$WBG_VERSION" wasm-bindgen-cli
    fi
  else
    echo "==> wasm-bindgen $WBG_VERSION already installed"
  fi
fi

# 3. System packages: CRAN apt repo (R >= 4.4/4.5 for p3m.dev binary compatibility) + native libs + lavapipe
if [ -r /etc/os-release ]; then
  # shellcheck disable=SC1091
  . /etc/os-release
fi
CODENAME="${VERSION_CODENAME:-noble}"

if [ "${ID:-}" = "ubuntu" ]; then
  CRAN_KEYRING="/usr/share/keyrings/cran-archive-keyring.gpg"
  CRAN_LIST="/etc/apt/sources.list.d/cran-r.list"
  if [ ! -f "$CRAN_KEYRING" ] || [ ! -f "$CRAN_LIST" ]; then
    echo "==> Adding CRAN Ubuntu apt repository (${CODENAME}-cran40)"
    if ! command -v curl >/dev/null 2>&1 || ! command -v gpg >/dev/null 2>&1; then
      sudo apt-get update -qq
      sudo apt-get install -y -qq --no-install-recommends ca-certificates curl gnupg
    fi
    curl -fsSL https://cloud.r-project.org/bin/linux/ubuntu/marutter_pubkey.asc \
      | gpg --dearmor \
      | sudo tee "$CRAN_KEYRING" >/dev/null
    echo "deb [signed-by=${CRAN_KEYRING}] https://cloud.r-project.org/bin/linux/ubuntu ${CODENAME}-cran40/" \
      | sudo tee "$CRAN_LIST" >/dev/null
  fi

  APT_PKGS=(
    r-base
    r-base-dev
    libmpfr-dev
    libgmp-dev
    libcurl4-openssl-dev
    libssl-dev
    libxml2-dev
    libfontconfig1-dev
    libharfbuzz-dev
    libfribidi-dev
    libfreetype-dev
    libpng-dev
    libtiff-dev
    libjpeg-dev
    mesa-vulkan-drivers
  )
  MISSING_APT=()
  for pkg in "${APT_PKGS[@]}"; do
    if ! dpkg -s "$pkg" >/dev/null 2>&1; then
      MISSING_APT+=("$pkg")
    fi
  done
  if [ "${#MISSING_APT[@]}" -gt 0 ]; then
    echo "==> Installing system packages: ${MISSING_APT[*]}"
    sudo apt-get update -qq
    sudo apt-get install -y -qq --no-install-recommends "${MISSING_APT[@]}"
  else
    echo "==> System packages already installed"
  fi
fi

# 4. Configure Posit Package Manager (p3m.dev) precompiled Linux binaries for R
P3M_REPO="https://p3m.dev/cran/__linux__/${CODENAME}/latest"
R_USER_LIB="$HOME/R/library"
mkdir -p "$R_USER_LIB"

RPROFILE="$HOME/.Rprofile"
P3M_MARKER="# caladrius-p3m-config"
if ! grep -qF "$P3M_MARKER" "$RPROFILE" 2>/dev/null; then
  cat >>"$RPROFILE" <<EOF
$P3M_MARKER
local({
  rver <- getRversion()
  options(
    repos = c(CRAN = "${P3M_REPO}"),
    HTTPUserAgent = sprintf(
      "R/%s R (%s)",
      rver,
      paste(rver, R.version["platform"], R.version["arch"], R.version["os"])
    ),
    Ncpus = max(1L, parallel::detectCores(logical = TRUE))
  )
})
EOF
fi

# Persist R_LIBS_USER in ~/.Renviron (read by every Rscript) and ~/.bashrc
grep -qxF "R_LIBS_USER=\"$R_USER_LIB\"" "$HOME/.Renviron" 2>/dev/null \
  || echo "R_LIBS_USER=\"$R_USER_LIB\"" >>"$HOME/.Renviron"
sed -i '/case \$- in/,/esac/d' "$HOME/.bashrc" 2>/dev/null || true
grep -qxF "export R_LIBS_USER=\"$R_USER_LIB\"" "$HOME/.bashrc" 2>/dev/null \
  || echo "export R_LIBS_USER=\"$R_USER_LIB\"" >>"$HOME/.bashrc"
export R_LIBS_USER="$R_USER_LIB"

# 5. Install all R packages used by oracle/scripts/*.R (nlme comes with r-base)
echo "==> Ensuring R oracle packages are installed (precompiled binaries from p3m.dev)"
Rscript -e '
  pkgs <- c(
    "deSolve",
    "digest",
    "expm",
    "jsonlite",
    "minpack.lm",
    "nlmixr2est",
    "PKNCA",
    "Rmpfr",
    "saemix"
  )
  installed <- rownames(installed.packages())
  missing <- setdiff(pkgs, installed)
  if (length(missing) > 0L) {
    message("Installing missing R packages: ", paste(missing, collapse = ", "))
    install.packages(missing, lib = Sys.getenv("R_LIBS_USER"), quiet = TRUE)
  } else {
    message("All R oracle packages already installed.")
  }
  # Verify every package + nlme loads cleanly
  for (p in c("nlme", pkgs)) {
    suppressPackageStartupMessages(library(p, character.only = TRUE))
  }
  message("R setup verified: ", R.version.string)
'

echo "==> Caladrius cloud environment ready."
