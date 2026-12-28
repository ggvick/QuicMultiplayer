#!/usr/bin/env bash
set -euo pipefail
engine=(docker)
if ! docker info >/dev/null 2>&1; then engine=(sudo -n docker); fi
# A test-only target using the same locked musl builder as QM.
sed '/^FROM gcr/,$d;s/cargo build --release --locked --bin qm .*$/cargo build --release --locked --example relay_check \&\& cp target\/release\/examples\/relay_check \/driver/' Dockerfile >.local/driver.Dockerfile
printf '\nFROM scratch\nCOPY --from=builder /driver /driver\n' >>.local/driver.Dockerfile
"${engine[@]}" build -f .local/driver.Dockerfile --output type=tar,dest=- . | tar -xO driver > .local/driver
chmod 755 .local/driver
