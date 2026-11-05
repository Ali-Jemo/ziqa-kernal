#!/bin/bash
# Build a LaTeX document with this machine's AppImage XeTeX setup.
# Usage: ./build.sh <dir-with-main.tex>
set -e
DIR="$(cd "$1" && pwd)"
cd "$DIR"
export TEXMFCNF=/home/jemo/.texlive-cnf
export TEXMFDIST=/usr/share/texmf-dist
for i in 1 2 3; do
  xetex --fmt=xelatex -no-pdf -interaction=nonstopmode main.tex >build.log 2>&1 || { tail -40 build.log; exit 1; }
done
xdvipdfmx -q main.xdv >xdv.log 2>&1 || { tail -20 xdv.log; exit 1; }
echo "OK: $DIR/main.pdf ($(pdfinfo main.pdf 2>/dev/null | awk '/Pages/{print $2}') pages)"
