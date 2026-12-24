#!/usr/bin/env bash
# Local counterpart of the `ci` job in .github/workflows/ci.yml, used by the
# Claude Code hooks in .claude/hooks/. Keep both in sync.
#
# Usage: ci.sh [install|quick|full]
#   install  system packages (Linux, root or sudo), toolchain and crates
#   quick    fmt and clippy
#   full     cargo xtask ci, as in CI
# Exit codes: 0 ok, 1 a check failed, 2 bad usage.
set -uo pipefail

MODE="${1:-full}"
case "$MODE" in install|quick|full) ;; *) echo "usage: $0 [install|quick|full]" >&2; exit 2 ;; esac

cd "$(git rev-parse --show-toplevel 2>/dev/null || pwd)" || exit 1

APT_PACKAGES=(pkg-config libxkbcommon-dev libwayland-dev libx11-dev libxcb1-dev libxcursor-dev
  libxrandr-dev libxi-dev libfontconfig1-dev libfreetype-dev libgl1-mesa-dev
  libasound2-dev libudev-dev libgtk-3-dev)

FAILED=()
run() {
  local name="$1"; shift
  echo "+ $*"
  "$@" || { echo "FAILED: $name" >&2; FAILED+=("$name"); }
}

case $MODE in
  install)
    if command -v apt-get >/dev/null 2>&1; then
      SUDO=()
      [[ $(id -u) -eq 0 ]] || SUDO=(sudo)
      run apt-update ${SUDO[@]+"${SUDO[@]}"} apt-get update
      run apt-install ${SUDO[@]+"${SUDO[@]}"} apt-get install -y --no-install-recommends "${APT_PACKAGES[@]}"
    fi
    run components rustup component add rustfmt clippy
    run fetch cargo fetch
    ;;
  quick)
    run fmt cargo fmt --all -- --check
    run clippy cargo clippy --workspace --all-targets -- -D warnings
    ;;
  full)
    run xtask-ci cargo xtask ci
    ;;
esac

if [[ ${#FAILED[@]} -gt 0 ]]; then
  echo "ci.sh $MODE: FAILED: ${FAILED[*]}" >&2
  exit 1
fi
echo "ci.sh $MODE: ok"
