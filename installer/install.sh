#!/bin/sh
set -eu

# BlumScript x86-64 Linux Installer
# Usage:
#   ./install.sh [--dir INSTALL_DIR] [--bin-dir BIN_DIR] [--no-path]
# Or remote one-liner:
#   curl -fsSL https://raw.githubusercontent.com/phoperlo/Blum-Script/main/installer/install.sh | sh

DEFAULT_DIR="${HOME}/.local/share/blumscript"
DEFAULT_BIN_DIR="${HOME}/.local/bin"
INSTALL_DIR="$DEFAULT_DIR"
BIN_DIR="$DEFAULT_BIN_DIR"
ADD_PATH=1

while [ $# -gt 0 ]; do
  case "$1" in
    --dir)
      INSTALL_DIR="$2"; shift 2 ;;
    --bin-dir)
      BIN_DIR="$2"; shift 2 ;;
    --no-path)
      ADD_PATH=0; shift ;;
    -h|--help)
      echo "BlumScript Linux Installer"
      echo "  --dir <path>      Install root (default: $DEFAULT_DIR)"
      echo "  --bin-dir <path>  Symlink target dir (default: $DEFAULT_BIN_DIR)"
      echo "  --no-path         Do not modify shell profile PATH"
      exit 0 ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1 ;;
  esac
done

ARCH=$(uname -m)
OS=$(uname -s)
if [ "$OS" != "Linux" ] || [ "$ARCH" != "x86_64" ]; then
  echo "[error] BlumScript native Linux package targets Linux x86_64 (detected: $OS $ARCH)." >&2
  exit 1
fi

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" 2>/dev/null && pwd || pwd)
SRC_ROOT=""
TMP_DIR=""

cleanup() {
  [ -n "$TMP_DIR" ] && [ -d "$TMP_DIR" ] && rm -rf "$TMP_DIR"
}
trap cleanup EXIT

if [ -f "$SCRIPT_DIR/bin/blumsc" ]; then
  SRC_ROOT="$SCRIPT_DIR"
elif [ -f "$SCRIPT_DIR/blumscript/bin/blumsc" ]; then
  SRC_ROOT="$SCRIPT_DIR/blumscript"
else
  echo "[blumsc] Fetching latest Linux x86_64 release from GitHub..."
  TMP_DIR=$(mktemp -d /tmp/blumsc_inst.XXXXXX)
  REL_JSON=$(curl -fsSL -H "User-Agent: BlumScript-Installer" -H "Accept: application/vnd.github+json" "https://api.github.com/repos/phoperlo/Blum-Script/releases/latest")
  ASSET_URL=$(printf '%s' "$REL_JSON" | tr ',' '\n' | grep '"browser_download_url"' | grep 'linux-x86_64\.tar\.gz' | head -n1 | sed 's/.*"browser_download_url"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/')
  if [ -z "$ASSET_URL" ]; then
    echo "[error] Could not locate linux-x86_64.tar.gz in latest release." >&2
    exit 1
  fi
  curl -fsSL -o "$TMP_DIR/blumscript.tar.gz" "$ASSET_URL"
  tar -xzf "$TMP_DIR/blumscript.tar.gz" -C "$TMP_DIR"
  if [ -f "$TMP_DIR/blumscript/bin/blumsc" ]; then
    SRC_ROOT="$TMP_DIR/blumscript"
  else
    SRC_ROOT="$TMP_DIR"
  fi
fi

if [ ! -f "$SRC_ROOT/bin/blumsc" ]; then
  echo "[error] Missing bin/blumsc in source package." >&2
  exit 1
fi

echo "[blumsc] Installing to $INSTALL_DIR..."
mkdir -p "$INSTALL_DIR/bin" "$INSTALL_DIR/std" "$INSTALL_DIR/selfhost" "$INSTALL_DIR/examples" "$BIN_DIR"

cp -f "$SRC_ROOT/bin/blumsc" "$INSTALL_DIR/bin/blumsc"
chmod +x "$INSTALL_DIR/bin/blumsc"

[ -d "$SRC_ROOT/std" ] && cp -rf "$SRC_ROOT/std/." "$INSTALL_DIR/std/"
[ -d "$SRC_ROOT/selfhost" ] && cp -rf "$SRC_ROOT/selfhost/." "$INSTALL_DIR/selfhost/"
[ -d "$SRC_ROOT/examples" ] && cp -rf "$SRC_ROOT/examples/." "$INSTALL_DIR/examples/"
[ -f "$SRC_ROOT/README.md" ] && cp -f "$SRC_ROOT/README.md" "$INSTALL_DIR/README.md"
[ -f "$SRC_ROOT/DOCUMENTATION.md" ] && cp -f "$SRC_ROOT/DOCUMENTATION.md" "$INSTALL_DIR/DOCUMENTATION.md"
[ -d "$SRC_ROOT/site" ] && mkdir -p "$INSTALL_DIR/site" && cp -rf "$SRC_ROOT/site/." "$INSTALL_DIR/site/"
[ -f "$SRC_ROOT/version.txt" ] && cp -f "$SRC_ROOT/version.txt" "$INSTALL_DIR/version.txt"
[ -f "$SRC_ROOT/edition.txt" ] && cp -f "$SRC_ROOT/edition.txt" "$INSTALL_DIR/edition.txt"

cat > "$INSTALL_DIR/uninstall.sh" <<EOF
#!/bin/sh
set -eu
rm -f "$BIN_DIR/blumsc"
rm -rf "$INSTALL_DIR"
echo "[blumsc] Uninstalled BlumScript from $INSTALL_DIR."
EOF
chmod +x "$INSTALL_DIR/uninstall.sh"

ln -sf "$INSTALL_DIR/bin/blumsc" "$BIN_DIR/blumsc"

if [ "$ADD_PATH" -eq 1 ]; then
  case ":${PATH:-}:" in
    *":$BIN_DIR:"*) ;;
    *)
      EXPORT_LINE="export PATH=\"$BIN_DIR:\$PATH\""
      for RC in "$HOME/.bashrc" "$HOME/.zshrc" "$HOME/.profile"; do
        if [ -f "$RC" ]; then
          if ! grep -F "$BIN_DIR" "$RC" >/dev/null 2>&1; then
            printf '\n# BlumScript\n%s\n' "$EXPORT_LINE" >> "$RC"
            echo "[blumsc] Added $BIN_DIR to $RC"
          fi
        fi
      done
      if [ ! -f "$HOME/.bashrc" ] && [ ! -f "$HOME/.zshrc" ] && [ ! -f "$HOME/.profile" ]; then
        printf '\n# BlumScript\n%s\n' "$EXPORT_LINE" >> "$HOME/.profile"
        echo "[blumsc] Created $HOME/.profile with $BIN_DIR"
      fi
      ;;
  esac
fi

echo ""
echo "[ok] BlumScript installed!"
echo "  Binary : $INSTALL_DIR/bin/blumsc"
echo "  Symlink: $BIN_DIR/blumsc"
echo "  Version: $("$INSTALL_DIR/bin/blumsc" --version 2>/dev/null || cat "$INSTALL_DIR/version.txt" 2>/dev/null || echo '1.2.0')"
echo ""
echo "If 'blumsc' is not immediately found, run:"
echo "  export PATH=\"$BIN_DIR:\$PATH\""
