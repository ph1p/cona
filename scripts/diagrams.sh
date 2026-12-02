#!/bin/sh
# Re-render every docs/diagrams/*.yu to an SVG next to it.
# Fails on any yuhwa diagnostic, so a broken diagram never lands.
set -eu
cd "$(dirname "$0")/../docs/diagrams"
for f in *.yu; do
  [ "$f" = cona-theme.yu ] && continue
  npx -y yuhwa lint "$f" cona-theme.yu
  npx -y yuhwa render "$f" -o "${f%.yu}.svg"
done
