PORT="${1:-8080}"
miniserve . --index index.html --port $PORT --header "Cross-Origin-Opener-Policy: same-origin" --header "Cross-Origin-Embedder-Policy: require-corp" --header "Cache-Control: no-cache"
