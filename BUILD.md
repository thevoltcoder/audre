# Build Instructions

## CLI

1. `cargo build --release`, or to run immediately, `cargo run --release -- <FILE> <TARGET>`
2. See `cargo run --release -- --help` for more information and options

## Web Assembly (WASM)

1. `cargo install wasm-pack`
2. Install [Binaryen](https://github.com/webassembly/binaryen/releases) (which includes `wasm-opt`)
3. `./wasm_build.sh`

### Quickly Test Using `miniserve`

1. `cargo install miniserve`
2. `miniserve . --index index.html --header "Cross-Origin-Opener-Policy: same-origin" --header "Cross-Origin-Embedder-Policy: require-corp"`

## License (HTML File)

1. `cargo install cargo-about`
2. `cargo about generate --config .about/about.toml .about/about.hbs > license.html`
