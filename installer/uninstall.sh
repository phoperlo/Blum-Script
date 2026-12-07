#!/bin/sh
set -eu

INSTALL_DIR="${1:-$HOME/.local/share/blumscript}"
BIN_LINK="${2:-$HOME/.local/bin/blumsc}"

if [ -L "$BIN_LINK" ] || [ -f "$BIN_LINK" ]; then
  rm -f "$BIN_LINK"
fi

if [ -d "$INSTALL_DIR" ]; then
  rm -rf "$INSTALL_DIR"
  echo "[blumsc] Removed $INSTALL_DIR"
else
  echo "[blumsc] Nothing installed at $INSTALL_DIR"
fi
