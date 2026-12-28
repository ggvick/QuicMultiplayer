# Security reporting

Report suspected vulnerabilities privately to the maintainer through the repository host's private vulnerability reporting feature when available, or an established private maintainer contact. If neither exists, request a private contact without revealing details. No public reporting mailbox has been designated.

Include the affected commit, environment, impact, minimal steps using disposable rooms and redacted evidence. Omit signing keys, tokens, SDP, user payloads and production configuration. Avoid testing live deployments. Allow maintainers to assess the report and coordinate fixes before public disclosure.

## Credential exposure

If credentials appear in Git, a CI log, an image or a rendered configuration, revoke or rotate them immediately. Stop distributing affected artifacts, remove exposed copies and review access logs. Coordinate any history cleanup with the repository owner and other clone holders. Deleting a file from the latest revision leaves older revisions accessible.

For a suspected signing key compromise disable the affected game in the file-backed registry and verify the change in local status. Removing a key stops new commands but leaves existing memberships intact. If reload fails or the registry is inline, recreate the service with corrected settings. This interrupts all managed sessions. Rotate exposed TLS and application credentials through their respective operators.

A compromised QM process with a read-only ACME mount can read the entire dedicated store. Treat the dedicated account and all certificates in it as exposed. Follow the issuer's revocation and account recovery procedures. Never include a store, private key, environment dump or token in a report. See the [isolation requirements](docs/traefik.md).
