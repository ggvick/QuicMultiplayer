# Source from project root in a dedicated development shell.
export QM_TLS_CERT_FILE="$PWD/.local/dev/chain.pem"
export QM_TLS_KEY_FILE="$PWD/.local/dev/tls.key"
export QM_GAMES_JSON_FILE="$PWD/.local/dev/games.json"
export NODE_EXTRA_CA_CERTS="$QM_TLS_CERT_FILE"
