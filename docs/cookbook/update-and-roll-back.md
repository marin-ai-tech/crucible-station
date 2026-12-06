# Stage an update and roll back on refusal

The installer can prepare a new package version while the current server runs, switch to it in a maintenance window
and switch back if the new version is refused. This recipe walks through `stage`, `install` and `rollback` and how to
handle an `UNCERTAIN` result.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

The candidate runs, or the previous version runs again with the preserved state.

## Before you start

- A verified candidate archive signed by a key you trust, and that key's public file.
- The same compatibility values and module flags you used for the current install ([Install the
  package](install-the-package.md)). Collect them once in a shell array, with `modules` built as in that recipe and
  `KEY` set to the public key file:

  ```bash
  flags=(--id station --core 0.2.0 --abi 1 --os linux --arch x86_64
    --schema-sha256 "$STATION_SCHEMA_SHA256" "${modules[@]}" --trusted-key "$KEY")
  ```
- If the round must survive the update, the current session runs with `--rollback-witness`
  ([Recover a round](recover-a-round.md)).

## Steps

1. While the server runs, stage the candidate. `stage` takes only a shared lock, so it works next to a running
   server:

   ```bash
   python3 -E -s -B tools/plugin-preflight/install_package.py stage \
     --store "$HOME/station/store" "${flags[@]}" --archive "$CANDIDATE"
   ```

2. At the maintenance window, type `quit` in the runner. Keep the witness and the closed profile database. Make a
   writable copy of the profile database for the candidate.

3. Select the candidate. Run `install` with the same archive; because it is already staged, this only selects it:

   ```bash
   python3 -E -s -B tools/plugin-preflight/install_package.py install \
     --store "$HOME/station/store" "${flags[@]}" --archive "$CANDIDATE"
   ```

4. Start the runner with the candidate's copy of the profiles. Check the `installed-package:` line.

5. If the start is refused, stop that process and roll back:

   ```bash
   python3 -E -s -B tools/plugin-preflight/install_package.py rollback \
     --store "$HOME/station/store" "${flags[@]}"
   ```

6. Start the previous version against the preserved profile database. To restore the round, use
   `--replay-admissions` with the preserved witness. Check that both clients regain their roles and bodies.

## Check the result

| Step | Expected output |
| --- | --- |
| `stage` | `staged: station--<version>--<sha256>; selection unchanged` |
| `install` | `installed and selected: station--<version>--<sha256>; no native code loaded` |
| `rollback` | `rolled back to: station--<previous version>--<sha256>; no native code loaded` |

`state.json` in the store shows the selection in `active` and the one before in `previous`.

## What can go wrong

| Message | Cause and fix |
| --- | --- |
| `REJECTED: store is busy` | `install` or `rollback` while a runner holds the store. Stop the runner first |
| `REJECTED: no previous version to restore` | Nothing was selected before. There is nothing to roll back to |
| `REJECTED: plugin version limit reached; remove an old version first` | The store already holds 16 versions |
| `UNCERTAIN: …; inspect state before retrying` (exit 2) | The selection change was written but not confirmed on disk. Read `state.json` and decide before you retry |
| The candidate refuses the old witness | A replay needs the same preset, tick rate, seed and map. A changed map or host cannot replay an old witness |

The shipped runner accepts only the release package key and the released `station.so`. A candidate signed with
another key installs, but the shipped runner refuses it. See [Build, sign and
install](../extending/build-sign-install.md#what-you-cannot-reproduce-with-the-public-tree).

## Terms

- [Store](../glossary.md#store) — the directory with the installed versions and the selection.
- [Installer](../glossary.md#installer) — `install_package.py`.
- [Rollback witness](../glossary.md#rollback-witness) — the round record used for a restore.

## See also

- [Recover a round](recover-a-round.md) — the witness in detail.
- [Operator handbook](../handbook/01-operator.md) — the update procedure in context.
- [Runner and installer options](../reference/runner-cli.md) — the installer commands.
