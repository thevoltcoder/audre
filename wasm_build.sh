wasm-pack build --target web --release --no-opt
rm pkg/.gitignore
echo 'Running wasm-opt...'
wasm-opt pkg/rickify_bg.wasm --enable-threads --enable-bulk-memory --enable-mutable-globals --enable-nontrapping-float-to-int -O2 -o pkg/rickify_bg.wasm
echo 'Done!'
