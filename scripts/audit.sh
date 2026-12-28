#!/usr/bin/env bash
# Linux x86-64. Keep scan inputs and reports local. Never print suspect contents.
set -euo pipefail
umask 077
cd "$(git rev-parse --show-toplevel)"
if [[ "$(git rev-parse --is-shallow-repository)" != false ]]; then
  echo 'Fetch full history before running the publication checks.' >&2
  exit 1
fi
if [[ -n "$(git ls-files --cached --ignored --exclude-per-directory=.gitignore)" ]]; then
  echo 'Ignored files are tracked. Review git ls-files -ci --exclude-per-directory=.gitignore privately.' >&2
  exit 1
fi

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
download() {
  curl --proto '=https' --proto-redir '=https' --fail --silent --show-error --location \
    --retry 3 --max-time 120 "$1" --output "$work/tool.tgz"
  printf '%s  %s\n' "$2" "$work/tool.tgz" | sha256sum --check --status
  tar -xzf "$work/tool.tgz" -C "$work" --no-same-owner --no-same-permissions "${@:3}"
}

download https://github.com/gitleaks/gitleaks/releases/download/v8.30.1/gitleaks_8.30.1_linux_x64.tar.gz \
  551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb gitleaks
"$work/gitleaks" git --no-banner --redact --log-opts='--all --full-history' .
"$work/gitleaks" git --no-banner --redact --pre-commit --staged .
# Include new and edited files, without copying ignored local fixtures.
mkdir "$work/source"
git ls-files --cached --others --exclude-standard -z |
  tar --null --files-from=- -cf - | tar -xf - -C "$work/source"
"$work/gitleaks" dir --no-banner --redact "$work/source"

download https://github.com/rustsec/rustsec/releases/download/cargo-audit/v0.23.0/cargo-audit-x86_64-unknown-linux-gnu-v0.23.0.tgz \
  b77993532b253fcbf550996d7716465ec3d734d4e74e7f87bfb65a19add0fb59 \
  --strip-components=1 cargo-audit-x86_64-unknown-linux-gnu-v0.23.0/cargo-audit
"$work/cargo-audit" audit --db "$work/advisories"
npm audit
