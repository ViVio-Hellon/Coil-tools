#!/usr/bin/env bash
# 前の版(before/)で作ったデータを、この版がそのまま使えるか(Linux)。引数は carry.js check へ渡す
set -eu
cd "$(dirname "$0")/.."
work=$(mktemp -d)
npm install --no-save playwright
npx playwright install --with-deps chromium
python -c "import sys; sys.path.insert(0, 'tools'); import e2e_scenarios, pathlib; e2e_scenarios.make_sources(pathlib.Path('$work/sample'))"
COIL_PACKING_TOOLS_ROOT="$PWD/before" node tools/carry.js seed --exe "$PWD/before/src-tauri/target/debug/coil-headless" --sample "$work/sample" --data "$work/data"
COIL_PACKING_TOOLS_ROOT="$PWD" node tools/carry.js check --exe "$PWD/src-tauri/target/debug/coil-headless" --data "$work/data" "$@"
