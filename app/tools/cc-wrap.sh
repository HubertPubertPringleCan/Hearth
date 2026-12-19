#!/bin/sh
# Linker helper: use the local C compiler when there is one, otherwise ask the
# host system for its compiler (needed when building inside a Flatpak sandbox).
if command -v cc >/dev/null 2>&1; then
  exec cc "$@"
fi
if command -v gcc >/dev/null 2>&1; then
  exec gcc "$@"
fi
if command -v flatpak-spawn >/dev/null 2>&1; then
  exec flatpak-spawn --host cc "$@"
fi
echo "No C linker found (install gcc)" >&2
exit 1
