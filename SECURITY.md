# Security Policy

## Supported versions

| Version | Supported |
|---|---|
| 0.1.x | Yes |
| < 0.1 | No |

Only the latest release line receives security fixes. Before 1.0,
fixes land on the newest 0.x release; please upgrade before reporting
an issue against an older build.

## Reporting a vulnerability

Please do not open a public issue for security problems.

Use GitHub's private vulnerability reporting instead: go to the
repository's **Security** tab and choose **Report a vulnerability**
(GitHub Security Advisories). That opens a private channel with the
maintainers.

Include as much of the following as you can:

- The version (`aivora version`) and operating system.
- A minimal reproduction: configuration shape (with keys removed),
  the prompt or tool call involved, and what happened.
- What you expected instead, and the impact you believe it has.

You can expect an acknowledgement, an assessment of severity, and a
fix or mitigation plan. Please give maintainers a reasonable window
to ship a fix before disclosing publicly.

## Scope notes

Aivora Code runs shell commands and edits files on the user's machine
at the model's request, behind a permission gate. Reports that are
especially useful:

- A tool call that executes without passing the gate, or that escapes
  the active permission mode, rules, or blocklist.
- API keys or other secrets leaking into logs, telemetry, error
  messages, or session storage.
- Session or telemetry data being written somewhere other than the
  documented local locations, or sent over the network.

The gate is a guardrail, not a sandbox: running with
`--permission-mode full-access` or `--yes` in a directory you cannot
afford to lose is outside the threat model.
