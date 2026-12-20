# Permissioned extensions for traffic inspection

[Roadmap](roadmap.md) · [Parity](burp-parity.md#extensions) ·
[User guide](workbench.md#extensions) · [Issue #72](https://github.com/andyintheshell/perseid/issues/72)

**Decision for the prototype.** An extension is a local JSON recipe. Perseid
owns the history menu, input preview, Run button and output view. Only the
host reads a selected capture. The recipe can transform the text visible in
the editor when the user clicks **Run**. It receives no handle to the proxy.

## Threat model

Protect credentials, personal data, other projects, capture integrity and proxy
availability. Trust the host implementation and its bundled catalog. Treat
imported recipes, saved definitions, imported projects and every field of a
capture as untrusted. A recipe author can ask for misleading actions in a
description. A remote peer can put secrets into unexpected fields.

| Threat | Boundary |
| --- | --- |
| A recipe echoes or encodes everything it sees | Build the summary from fixed keys and counts before the editor receives input. No raw message is available to any step in this mode. |
| A peer hides a token in a URL, custom header name, value, reason phrase or body | Copy none of those strings. Count only exact, case-insensitive matches for a fixed list. Even counts can reveal authentication or cookie use. |
| A recipe tries to read files, send data or change traffic | The closed set of steps has no such operations. Unknown steps and manifest fields fail parsing. The host alone handles file selection, opening a fixed documentation link and explicit clipboard actions. |
| Bad data or expansion interrupts normal work | Validate recipes, bound step count and text size, discard failed results and keep execution out of the forwarding path. See failure isolation below. |
| A user shares a secret through a definition or result | Definitions persist across projects. Review them before installing or sharing. The host never automatically copies output. Full input, copied text and pasted data may still contain secrets. |

**Non-goals** include BApp compatibility, a stable binary ABI, loading native
libraries or scripts, remote marketplaces, passive subscriptions, editing
traffic, automatic requests and scanner or crawler integration. This design
does not protect against a compromised host, OS, clipboard or crash dump.

## Input and UI contract

**Send to Extensions** on one history row offers two choices. Opening the
menu grants nothing. Neither selection runs a tool or persists a permission.

- **Header summary (counts only)** creates a JSON object with `direction`
  and `header_counts`. Values count matching captured fields, including
  duplicates. Zero means absent. No arbitrary string from the message is
  included. No body is read by the summary builder.
- **Full message (may include credentials and body)** explicitly copies the
  reconstructed head and retained body of this one request or response.
  A missing response never falls back to the request. Non-UTF-8 or oversized
  input clears the previous workspace and displays an error. Treat this
  input like pasted text. Any tool you subsequently run can read it until
  you clear or replace it or switch projects.

| Direction | Keys in `header_counts` |
| --- | --- |
| `request` | `authorization`, `content-type`, `cookie`, `origin`, `proxy-authorization`, `referer` |
| `response` | `content-security-policy`, `referrer-policy`, `set-cookie`, `strict-transport-security`, `x-content-type-options`, `x-frame-options` |

A manifest contributes one named choice and description to **Run**. Its
interface is UTF-8 text in, UTF-8 text or an error out. Output is plain text.
There is no callback into history, the cookie jar, project storage or the
network. Scope filters control visibility in the workbench. A user can
inspect any selectable captured row, including an out-of-scope row. This
does not grant authority to send requests. Future automated checks would
need a separate design with host-enforced scope and per-request authorization.

## Lifecycle and compatibility

The offline catalog ships with Perseid and updates with the app. Users
can inspect, customize and install unsigned JSON by hand. There is no
directory scan, automatic download, background activation or update check.
Replace a custom tool by removing it and installing a reviewed definition.
Disabling a tool removes it from Run. Removing it deletes its saved entry.

The current unversioned manifest is the experimental v1 format. See the
[step reference](workbench.md#build-a-custom-extension). The app stores
built-in names, custom definitions and enabled flags under
`perseid.extensions.v1`. Input and results stay out of that snapshot.
Restoration validates custom steps and skips unavailable built-ins.
On restoration failure the app reports the error and leaves the original
snapshot untouched. Keep existing step semantics within v1. Incompatible
changes need a new format and explicit migration. Never silently widen
access for a saved recipe.

## Crash and failure isolation

- The editor and file importer accept definitions up to 16 KiB. Restored
  settings bypass this byte limit. All recipes require 1–16 steps. Input and each
  step result must fit in 256 KiB. Invalid input, a missing JSON pointer
  or an oversized result stops the run. The runner clears stale output
  and reports the error. It publishes no partial result.
- The engine runs synchronously on immutable input in the UI process.
  An unwind boundary around the transform converts a Rust unwinding panic
  to a generic error. The next invocation starts fresh. The normal panic
  hook can still run. Proxy tasks never wait for an extension decision.
- **Limit of this prototype.** There is no OS sandbox, hard memory quota
  or deadline. A slow host step can stall the UI. An abort, exhausted
  memory, stack overflow or native crash can still terminate Perseid and
  its embedded proxy. Only host-implemented steps are permitted.
- **Before accepting executable extensions**, require a disposable worker
  process per invocation. Deny network, filesystem, inherited handles and
  process creation through an OS sandbox. Allow only bounded, length-checked
  request and result messages over private pipes. Apply CPU and memory
  limits and a host deadline. On timeout, cancellation, broken pipe, crash
  or malformed reply, kill and reap the worker, discard the result and
  disable automatic retries. Reject late replies after a project switch.
  Fail closed on platforms missing isolation. Never fall back to loading
  code in the host. These are future requirements, not current capabilities.

## Proof of concept

Install the **Header audit** example in **Extensions → Custom**. Send a
response header summary from HTTP history and click **Run**.

```json
{
  "name": "Header audit",
  "description": "Show missing (0) and repeated headers in a header summary from HTTP history.",
  "steps": [{"json_pointer": "/header_counts"}, "pretty_json"]
}
```

For a response containing two Set-Cookie fields and no Content-Security-Policy,
the output includes `"set-cookie": 2` and `"content-security-policy": 0`.
Counts indicate presence and duplication only. They cannot assess the
content of a policy.

Run the same tests on Linux, macOS and Windows from the repository root.

```sh
cargo test --locked --lib extensions
```

The [proof of concept](../crates/perseid/src/app/extensions/history.rs)
installs the editor example and checks both directions against synthetic
traffic. An identity recipe verifies the entire input, including after a
full transfer. The [menu test](../crates/perseid/src/app/proxy.rs) exercises
both choices with binary bodies. The [engine tests](../crates/perseid/src/app/extensions/engine.rs)
cover invalid recipes, expansion limits and recovery from an unwinding panic.
These headless checks do not exercise installers or native desktop rendering.

## Review and evidence

The initial review of `a13799b` and its merge `9ee00e6` found that both
history actions sent full captured messages. The prototype moves that choice
into an explicit submenu and builds the limited input directly from parsed
header names. The Custom editor example avoids reserving a new catalog name
that could collide with existing user definitions.

On 2026-12-20 a second Codex agent reviewed this design against
[`b711ec4`](https://github.com/ToNorz/perseid/commit/b711ec4c5c4715d3b5651843c301bf76f28be0e9).
The review checked the count-only input, explicit full-message path, saved
definitions and panic boundary. It found no blockers and clarified the
UTF-8 check and import limit above. Upstream maintainer approval is pending.

All 12 extension tests passed on each native runner in
[run 50655228094](https://github.com/ToNorz/perseid/actions/runs/50655228094)
at that commit. The regular workspace suite includes the same tests.

| Runner | Verified Rust host |
| --- | --- |
| [Linux](https://github.com/ToNorz/perseid/actions/runs/50655228094/job/156305548643) | `x86_64-unknown-linux-gnu` |
| [macOS](https://github.com/ToNorz/perseid/actions/runs/50655228094/job/156305548779) | `aarch64-apple-darwin` |
| [Windows](https://github.com/ToNorz/perseid/actions/runs/50655228094/job/156305548419) | `x86_64-pc-windows-msvc` |
