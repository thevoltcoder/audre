wasm-pack build --target web --release --no-opt
rm -f pkg/.gitignore pkg/README* pkg/LICENSE*
echo 'Running wasm-opt...'
wasm-opt pkg/audre_bg.wasm --enable-threads --enable-bulk-memory --enable-mutable-globals --enable-nontrapping-float-to-int -Os -o pkg/audre_bg.wasm
echo 'Updating tpl.html...'
cargo about generate --config .about/about.toml .about/about.hbs > tpl.html
echo 'Done!'
