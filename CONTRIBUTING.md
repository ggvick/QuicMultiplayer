# Contributing

Keep game logic, account systems and deployment-specific integrations outside the service. Work on a local branch. Use stable Rust, Node 24, npm and the commands in [testing](docs/testing.md). Keep both lockfiles under version control.

* Put wire types and interoperability vectors in `qm-protocol`. Add a versioned migration for breaking changes. Update the browser and backend SDKs independently.
* Keep transactional state changes synchronous in `qm-core`. Never hold its lock over network waits. Test invalid claims, duplicate operations, concurrent joins and bounded failure paths.
* Describe operator settings in `Limits` or `config::reference`. Build the binary, run `npm run config` and include the regenerated schemas, manifests, template and reference. `npm run config -- --check` detects drift.
* Format Rust with `cargo fmt --all`. Use the repository Prettier configuration for TypeScript, JavaScript and examples. Run the native tests and Docker smoke suite before proposing a release.
* Include reproducible test results and explicitly identify untested browsers or platforms. Keep private material, local settings, dependencies and build outputs out of patches. Follow [security reporting](SECURITY.md) for sensitive issues.

## Before publishing to GitHub

1. Run `scripts/audit.sh` and the [verification suite](docs/testing.md) from a full clone. Check the staged file list with `git diff --cached --name-status` and privately review the patch. Only the two generated environment templates belong in version control. Keep actual settings, key material, ACME stores and service logs outside Git.
2. Review commit author and committer addresses locally. A [GitHub noreply address](https://docs.github.com/en/account-and-profile/how-tos/email-preferences/setting-your-commit-email-address) affects future commits. Review old history before making it public. A fresh repository created from a reviewed source snapshot can omit earlier metadata.
3. Include the [MIT License](LICENSE) in source and binary distributions. Preserve the copyright and permission notices.
4. Enable [push protection](https://docs.github.com/en/code-security/concepts/secret-security/push-protection) and private vulnerability reporting where available. Require the QM checks on the default branch. The workflow needs read-only repository contents and uses disposable fixtures. Keep deployment credentials out of CI and review updates to [pinned actions](https://docs.github.com/en/actions/reference/security/secure-use) and scanner checksums.
