# Worked examples

The worked examples combine several cookbook recipes into one complete run, in the order you would do them. Each
example says what was validated for the release and what is a walkthrough built from the tools and guides. Read the
status note before you rely on an example.

## On this page

- [Examples](#examples)
- [What "validated" means here](#what-validated-means-here)
- [Terms](#terms)
- [See also](#see-also)

## Examples

| Example | What it shows | Status |
| --- | --- | --- |
| [A first field session](first-field-session.md) | Verify, install, run a two-client Greenshift round, stop with a witness and restore it | The release acceptance covered a two-client round and a cold rollback with these tools. This page is a walkthrough of that procedure; it was not re-run as written |
| [Custom Greenshift limits](custom-greenshift-limits.md) | Change a slot set, build a development package with your own key, inspect and install it | Walkthrough only. The end-to-end run has not been done, and the shipped runner does not serve a self-signed package |

## What "validated" means here

- **Validated** means the release's acceptance recorded the outcome with the shipped bytes: 74 scenarios with 599
  checked outcomes, a round with two stock clients, and a cold rollback in which both clients regained their roles
  and bodies.
- **Walkthrough** means every command and file name comes from the release's tools, sources and guides, but nobody
  has run that exact sequence and recorded the output for these pages.
- **Untested** marks a step whose outcome nobody knows, such as running a self-signed package on a copy of the host distribution whose package anchor you replaced.

## Terms

- [Acceptance scenario](../glossary.md#acceptance-scenario) — one of the 74 scripted checks.
- [Rollback witness](../glossary.md#rollback-witness) — the round record used for a restore.
- [Greenshift](../glossary.md#greenshift) — the default profile.

## See also

- [Cookbook](../cookbook/README.md) — the single recipes these examples combine.
- [Quickstart](../02-quickstart.md) — the shortest path to a running round.
- [Handbook](../handbook/README.md) — the same work by role.
