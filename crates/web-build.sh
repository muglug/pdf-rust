#!/bin/bash
# Builds the viewer for browsers: web-build.sh [FOLDER] [OPTION OF RUNE'S web-build.sh]...
#
# Any web server can serve the folder, target/web unless given, over HTTPS or from localhost.
# This needs Python 3.11 or later, Rust's wasm32-unknown-unknown target, and wasm-bindgen's
# command line tool in the version that Cargo.lock has of wasm-bindgen.
set -euo pipefail
cd "$(dirname "$0")/.."
out=target/web
if [[ $# -gt 0 && $1 != -* ]]; then
    out=$1
    shift
fi

# What draws pages, in Web Workers. Its name says what's in it, so that none is kept too long.
cargo rustc --release -p pdf-draw --lib --crate-type cdylib --features guest \
    --target wasm32-unknown-unknown
read -r target rune < <(cargo metadata --format-version 1 --filter-platform wasm32-unknown-unknown |
    python3 -c '
import json, os, sys
m = json.load(sys.stdin)
rune = next(p for p in m["packages"] if p["name"] == "rune")
# From its folder up to that of its repository.
root = os.path.dirname(rune["manifest_path"])
while not os.path.exists(os.path.join(root, "scripts/web-build.sh")):
    root = os.path.dirname(root)
print(m["target_directory"], root)')
module=$target/wasm32-unknown-unknown/release/pdf_draw.wasm
name=pdf-draw-$(shasum -a 256 "$module" | cut -c 1-12).wasm

# For its size, most of which is Rune's: what has to be fast is in the module above.
#
# Rune's script takes the spelling checks of the desktop app to be in this one too, and would build
# them. Give it an empty file for them instead.
spelling=$(mktemp)
trap 'rm -f "$spelling"' EXIT
SPELL_WASM=$spelling PDF_DRAW_MODULE=$name \
    "$rune/scripts/web-build.sh" pdf-viewer --size --out "$out" "$@"
rm -f "$out"/spell*.wasm "$out"/pdf-draw-*.wasm
cp "$module" "$out/$name"
echo "$out"
