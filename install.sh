#!/bin/sh
# Installs the newest release of this fork of opensrc at ~/.local/bin/opensrc.
# curl -fsSL https://raw.githubusercontent.com/linhvu0711/opensrc/main/install.sh | sh
set -eu

RELEASE=https://github.com/linhvu0711/opensrc/releases/latest/download
BIN_DIR="$HOME/.local/bin"

fail() {
  echo "Error: $1" >&2
  exit 1
}

# The name of this machine's file in a release.
file_name() {
  case "$(uname -s)" in
    Darwin) os=darwin ;;
    Linux)
      os=linux
      if ldd --version 2>&1 | grep -qi musl; then os=linux-musl; fi
      ;;
    *) fail "no opensrc file for $(uname -s) $(uname -m)" ;;
  esac
  case "$(uname -m)" in
    x86_64 | amd64) arch=x64 ;;
    arm64 | aarch64) arch=arm64 ;;
    *) fail "no opensrc file for $(uname -s) $(uname -m)" ;;
  esac
  echo "opensrc-$os-$arch"
}

sha256() {
  if command -v sha256sum >/dev/null; then
    sha256sum "$1"
  else
    shasum -a 256 "$1"
  fi | cut -d ' ' -f 1
}

download() {
  curl -fsSL "$RELEASE/$1" -o "$TEMP/$1" || fail "could not download $RELEASE/$1"
}

main() {
  file=$(file_name)

  # Next to the target, so the last step is a rename and never half a file.
  mkdir -p "$BIN_DIR"
  TEMP=$(mktemp -d "$BIN_DIR/.opensrc-XXXXXX")
  trap 'rm -rf "$TEMP"' EXIT
  trap 'exit 1' HUP INT TERM

  download CHECKSUMS.txt
  expected=$(awk -v file="$file" '$2 == file { print $1 }' "$TEMP/CHECKSUMS.txt")
  [ -n "$expected" ] || fail "no checksum for $file"
  download "$file"
  [ "$(sha256 "$TEMP/$file")" = "$expected" ] || fail "checksum does not match for $file"

  chmod 755 "$TEMP/$file"
  version=$("$TEMP/$file" --version) || fail "$file does not run on this machine"
  mv -f "$TEMP/$file" "$BIN_DIR/opensrc"
  echo "Installed $version at $BIN_DIR/opensrc"

  case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *) echo "$BIN_DIR is not on your PATH. Add it to run opensrc by name." ;;
  esac
}

# Last line on purpose: a download cut short runs nothing.
main
