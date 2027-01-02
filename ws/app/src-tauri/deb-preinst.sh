#!/bin/sh
# Run by dpkg before it unpacks anything (tauri.conf.json: bundle.linux.deb).
# Releases are built for processors with AVX2 (.github/workflows/release.yml):
# on another, Workspace would end as it starts, so what is installed stays.
set -e
if [ "$1" != abort-upgrade ] && [ -r /proc/cpuinfo ] && ! grep -qw avx2 /proc/cpuinfo; then
  echo "Workspace needs a processor with AVX2 (most since 2015), which this computer does not have. Nothing was changed. You can build Workspace for this computer from its source: see DEVELOPING.md." >&2
  exit 1
fi
