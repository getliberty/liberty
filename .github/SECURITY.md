# Reporting a vulnerability

Please keep suspected vulnerabilities private. This includes access across projects,
unexpected public asset access, exposed credentials and permission bypasses.

On GitHub, open **Security → Report a vulnerability** if available. If the button
is missing, ask for a private reporting channel in a blank issue. A title such as
“Private maintainer contact requested” is enough. Leave out the affected feature,
technical details and attachments until you have a verified private channel.

## What to send privately

- The affected commit or release, deployment method and relevant configuration.
- The minimum access required, the expected boundary and what crossed it.
- Steps to reproduce on an isolated instance you control, using synthetic data.
- Any known workaround and a way to reach you for follow-up.

Remove credentials, cookies, invitation links, signing keys and real user data.
If you find exposed credentials, alert their owner privately so they can revoke
them. Stop testing if you encounter someone else's data.

## Scope

Liberty is in pre-release. Include the exact affected build even if you
cannot reproduce on the latest development commit. There is no maintained
stable release line yet. Please coordinate disclosure with the maintainers
so operators can receive mitigation or upgrade instructions.
