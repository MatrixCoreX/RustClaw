#!/bin/bash
# Build only the native recognizer. The training toolchain pulls in a second
# Python through GObject introspection on Intel hosts without Homebrew bottles.
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "$(uname -s)" == Darwin ]] || {
  echo 'macos_ocr_requires_native_ci' >&2; exit 64;
}
destination="${1:?destination required}"
[[ "$destination" == /* && ! -e "$destination" && ! -L "$destination" ]] || exit 64
minimum="${MACOSX_DEPLOYMENT_TARGET:?deployment target required}"
[[ "$minimum" =~ ^[0-9]+\.[0-9]+$ ]] || exit 64
work="$(mktemp -d "${RUNNER_TEMP:?}/macos-ocr.XXXXXX")"
trap 'rm -rf "$work"' EXIT

fetch_checked() {
  local file="$work/$1" digest="$2" url="$3"
  curl --fail --location --retry 3 --proto '=https' --proto-redir '=https' --output "$file" "$url"
  printf '%s  %s\n' "$digest" "$file" | shasum -a 256 -c -
}

models=https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/4.1.0
fetch_checked "tesseract.tar.gz" 0344a7f4dee60cb59aa3898537db71e704657e7ed5d1ab3d4abf21f15c8a6cdd \
  https://github.com/tesseract-ocr/tesseract/archive/refs/tags/5.5.6.tar.gz
fetch_checked "eng.traineddata" 7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2 "$models/eng.traineddata"
fetch_checked "osd.traineddata" 9cf5d576fcc47564f11265841e5ca839001e7e6f38ff7f7aacf46d15a96b00ff "$models/osd.traineddata"
fetch_checked "eurotext.tif" 7b9bd14aba7d5e30df686fbb6f71782a97f48f81b32dc201a1b75afe6de747d6 \
  https://raw.githubusercontent.com/tesseract-ocr/test/6dd816cdaf3e76153271daf773e562e24c928bf5/testing/eurotext.tif

export HOMEBREW_NO_AUTO_UPDATE=1
brew install cmake nasm pkgconf ninja leptonica git
lept="$(brew --prefix leptonica)"
mkdir "$work/src"
tar -xzf "$work/tesseract.tar.gz" -C "$work/src" --strip-components=1
# Upstream replaces PKG_CONFIG_PATH when HOMEBREW_PREFIX is exported.
unset HOMEBREW_PREFIX
export PKG_CONFIG_PATH="$lept/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
pkg-config --atleast-version=1.80 lept
cmake -G Ninja -S "$work/src" -B "$work/build" \
  -DCMAKE_INSTALL_PREFIX="$work/install" -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_OSX_DEPLOYMENT_TARGET="$minimum" -DCMAKE_PREFIX_PATH="$lept" \
  -DCMAKE_EXE_LINKER_FLAGS=-Wl,-headerpad_max_install_names \
  -DBUILD_SHARED_LIBS=OFF -DBUILD_TRAINING_TOOLS=OFF -DENABLE_NATIVE=OFF
cmake --build "$work/build" --parallel 4
cmake --install "$work/build"
mkdir -p "$work/install/share/tessdata"
cp "$work/"*.traineddata "$work/install/share/tessdata/"
export TESSDATA_PREFIX="$work/install/share/tessdata"
"$work/install/bin/tesseract" "$work/eurotext.tif" stdout -l eng > "$work/recognized.txt"
grep -Eiq 'quick.*brown.*fox.*jumps' "$work/recognized.txt"
mv "$work/install" "$destination"
