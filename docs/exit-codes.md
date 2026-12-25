# Exit codes

These numbers are a stable part of the CLI. With `--json`, errors are written to stderr as
`{"error":{"code":"usage","exit_code":2,"message":"..."}}`.

| Exit | `code` | Meaning |
|---|---|---|
| 0 | `ok` | Success |
| 1 | `failure` | Any error not listed below |
| 2 | `usage` | Bad command, flag or argument |
| 3 | `config` | Invalid or missing configuration |
| 4 | `not_found` | A named item does not exist |
| 5 | `conflict` | Ownership, lock or concurrent-change conflict |
| 6 | `auth` | Authentication failed |
| 7 | `unavailable` | A network or remote service could not be reached |
| 130 | `interrupted` | Stopped by the user |

Codes 6, 7 and 130 are reserved: nothing returns them yet.

`aifx agent run` replaces itself with the agent, so after a successful launch the exit status
and signals are the agent's own.
