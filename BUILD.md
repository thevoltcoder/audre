# Build Instructions

> [!IMPORTANT]
> Install Rust and `cargo` if you haven't:
> 
> ```sh
> curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
> ```

## CLI

> [!NOTE]
> The CLI is intended for testing, and does not have a license to be distributed. For regular use, prefer the web version.

1. Build it, or run it immediately:

   ```sh
   cargo build --release --features cli
   ```

   ```sh
   cargo run --release --features cli -- <FILE> <TARGET>
   ```

2. See all options:

   ```sh
   cargo run --release --features cli -- --help
   ```

## Web Assembly (WASM)

1. Install `wasm-pack`:

   ```sh
   cargo install wasm-pack
   ```

2. Install [Binaryen](https://github.com/webassembly/binaryen/releases) (which includes `wasm-opt`)
3. Build:

   ```sh
   ./wasm_build.sh
   ```

### Quickly Test Using `miniserve`

1. Install `miniserve`:

   ```sh
   cargo install miniserve
   ```

2. Serve with the required headers:

   ```sh
   miniserve . --index index.html --header "Cross-Origin-Opener-Policy: same-origin" --header "Cross-Origin-Embedder-Policy: require-corp" --header "Cache-Control: no-cache"
   ```

## License (HTML File)

> [!IMPORTANT]
> `license.html` must be regenerated and shipped with every WASM build. Rickify's dependencies are distributed under licenses that require their copyright and license notices to be included with any distributed binary.

1. Install `cargo-about`:

   ```sh
   cargo install cargo-about --features cli
   ```

2. Generate the license file:

   ```sh
   cargo about generate --config .about/about.toml .about/about.hbs > tpl.html
   ```
