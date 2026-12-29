# Host a server

This page is for the person who runs Crucible Station for other players. It starts where the
[quickstart](02-quickstart.md) ends: the package is installed and `./station-server check` says that the server can
start. Here you prepare the client archive for the official launcher, open the server to a network, choose the game
settings and keep the server running.

You need no external keys, no accounts and no other services. After the client archive is built, the server works
without access to the internet.

## On this page

- [What you need](#what-you-need) — machine and software.
- [Commands](#commands) — install, check, run and stop.
- [Settings file](#settings-file) — where it is and how it is read.
- [Prepare the client archive](#prepare-the-client-archive) — so that players can use the launcher.
- [Open the server to players](#open-the-server-to-players) — address, ports and what the server does not check.
- [Game mode](#game-mode), [Antagonists](#antagonists) and [Length of a shift](#length-of-a-shift)
- [Run it as a service](#run-it-as-a-service) — systemd.
- [Data and backups](#data-and-backups)
- [Update](#update)
- [Common problems](#common-problems)
- [All settings](#all-settings)
- [Terms](#terms)
- [See also](#see-also)

## What you need

| Part | Requirement |
| --- | --- |
| System | Linux x86-64 with glibc 2.35 or newer |
| Software to run the server | Python 3.12, OpenSSL 3 |
| Software to build the client archive | Git and the .NET 10 SDK, on this or another Linux machine |
| Disk | At least 4 GB free while the client archive is built |
| Network | One port, UDP and TCP, 1212 by default |

In a test with 30 automated players on a four-core machine the server used less than one core and under 100 MB of
memory, and sent about 6 KB per second to each player. That is one measurement, not a promise for your machine.

## Commands

Run the commands inside the unpacked host directory, `crucible-station-host-standard-0.88.0-linux-x86_64/`.

| Command | What it does |
| --- | --- |
| `./station-server install <package.tar>` | Checks the signed package and selects it |
| `./station-server check` | Checks the settings, the host, the package and the map of the mode, without starting |
| `./station-server run` | Runs the server until you stop it |
| `./station-server stop` | Stops the server that uses the same settings, from another terminal |

Put `--config FILE` before the command to use another settings file, for example
`./station-server --config /srv/station/server.toml check`.

`run` prints `Station is ready` with the name, the mode and the address. In a terminal, type `quit` or press Ctrl+C to
stop. The server ends its work and saves the player profiles first. The next shift always starts by itself, so there
is no reason to restart the server between shifts.

A changed server or package is refused before the port opens. The message says which check failed.

## Settings file

Copy the example once and edit the copy:

```sh
cp server.example.toml server.toml
```

`station-server` reads `server.toml` next to itself. Every setting is optional. Relative paths start from the
directory of the settings file. An unknown name or a wrong value stops the start with an explanation, so a typing
error cannot go unnoticed. Settings are read at the start; restart the server after a change.

## Prepare the client archive

Players use the official Space Station 14 launcher. The launcher gets the matching game client from your server. The
Station release contains no client files, so you build this archive yourself from the official repository:

```sh
./build-client-zip --work "$HOME/station/client-source" --output "$HOME/station/client.zip"
```

The command downloads the pinned revision of Space Station 14, builds it and prints the size and the SHA-256 of the
archive. It takes several minutes. If the download breaks off, run the command again. Afterwards you may delete the
`client-source` directory.

Then name the archive in `server.toml` and restart the server:

```toml
[files]
client_zip = "/home/station/station/client.zip"
```

`run` now also prints the address for the launcher, `ss14://<server address>:1212`.

Build the archive again only when a new Station release asks for another client version. Space Station 14 code is under
the MIT license and most of its art is under CC BY-SA 3.0. By giving the archive to your players you distribute it, so
keep the license files that are inside.

## Open the server to players

By default the server listens on `127.0.0.1`, and only programs on the same machine can connect. To accept players
from a network, change the address:

```toml
[server]
name = "Our station"
address = "0.0.0.0"
port = 1212
```

`0.0.0.0` means every IPv4 network that the machine is connected to. You can name one address of the machine instead.

Allow the port in the firewall for **UDP** (the game) and **TCP** (the launcher's download and server information).
With `ufw`:

```sh
sudo ufw allow 1212/udp
sudo ufw allow 1212/tcp
```

Behind a home router, forward the same port for both protocols to the machine. Give your players the address
`ss14://<your public address>:1212`.

Know what you open:

- **The server does not check Space Station 14 accounts.** Anyone who can reach the port can join under any name. For a
  private group, prefer a VPN or a firewall rule for known addresses.
- The server does not appear in the public server list of the launcher. Players enter the address by hand.
- Two limits protect against floods: `max_connections_per_address` and `new_connections_per_minute`. Raise both when
  many players share one address, for example at a LAN party. The first one also limits how many of them can download
  the client at the same time. The server sends at most 32 copies of the client at once.
- Run the server under its own account without administrator rights.

## Game mode

`mode` selects what is played. Ordinary play is `shift`, the default.

| Mode | What it is |
| --- | --- |
| `shift` | A shift with all departments, a shuttle and, if you like, antagonists |
| `greenshift` | A calm station for at most three people, for a first look |
| `arena` | Deathmatch in a ring, up to 15 players |
| `dynamic` | The small Classic map with a director that picks events |
| `wizard`, `xenoborgs` | One special threat, with its own ship |

The other mode names run a single system or threat without the rest of the shift. They are listed in
[Profiles and presets](reference/profiles-and-presets.md).

## Antagonists

In the `shift` mode, `antagonists` decides who may threaten the crew.

| Value | Effect |
| --- | --- |
| `random` | Each shift is calm or has one mode that fits the number of ready players. This is the default |
| `none` | Every shift is calm |
| `thief`, `changeling`, `revenant`, `revolution`, `dragon`, `zombie` | Every shift has this mode, if enough players are ready |

[Antagonist modes](game/modes.md) describes the modes and the smallest number of players for each. Tell your players
about `roleconsent true`: without volunteers there is never a thief, a changeling or a revolution.

The choice is kept secret from the players. You can read it in the server log: `the shift mode is chosen`.

## Length of a shift

```toml
[game]
lobby_seconds = 120
round_seconds = 3600
```

`round_seconds` is the longest time a shift can last, between 60 seconds and 24 hours. The shuttle is called three
minutes before the end, so a shift below ten minutes leaves little time to work. With less than three minutes the
shuttle is called at once, and the shift still lasts about three minutes.

## Run it as a service

With systemd the server starts with the machine and comes back after a crash. This example assumes an account
`station`, the host unpacked in `/srv/station/host` and settings in `/srv/station/server.toml`. Save it as
`/etc/systemd/system/crucible-station.service`:

```ini
[Unit]
Description=Crucible Station
After=network-online.target
Wants=network-online.target

[Service]
User=station
ExecStart=/srv/station/host/station-server --config /srv/station/server.toml run
Restart=on-failure
TimeoutStopSec=45
NoNewPrivileges=true

[Install]
WantedBy=multi-user.target
```

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now crucible-station
journalctl -u crucible-station -f
```

`systemctl stop` lets the server end cleanly. All files of the host, the store and the data must belong to the account
that runs the service, because the server refuses files of other accounts.

## Data and backups

| Path | Content | Keep it? |
| --- | --- | --- |
| `server.toml` | Your settings | Yes |
| `data/profiles.sqlite` | Characters and preferences of the players | Yes; copy it while the server is stopped |
| `data/ticks.sqlite` | Timings, only with `tick_history = true` | No |
| `store/` | Installed packages | Can be installed again |
| `client.zip` | Client archive | Can be built again |

Nothing of a running shift is saved. If the server stops in the middle of a shift, that shift is lost and the next
start opens a new lobby.

To keep settings and data apart from the program, put `server.toml` into its own directory, as in the systemd example.
`store` and `data` are then created next to it.

## Update

A host and its package belong together, so update both.

1. Verify the new release as in the [quickstart](02-quickstart.md) and unpack the new host next to the old one.
2. Stop the server.
3. Copy `profiles.sqlite` to a safe place.
4. Install the new package with the new host: `./station-server --config /srv/station/server.toml install <package.tar>`.
5. Run `check`. If the release notes name a new client version, build the client archive again.
6. Start the server from the new directory. In the systemd example, replace `/srv/station/host`.

Compare your `server.toml` with the new `server.example.toml` for new settings.

To go back, stop the new server, install the **old** package with the **old** host as in step 4, put your copy of
`profiles.sqlite` back into `data`, and start the old host. Both hosts use one store here, and the update selected the
new package in it, which the old host refuses. To keep the two versions apart instead, see
[Update and roll back](cookbook/update-and-roll-back.md).

## Common problems

| What you see | Why | What to do |
| --- | --- | --- |
| `no settings file at …` | There is no `server.toml` | Copy `server.example.toml` |
| `no Station package in …` | Nothing is installed in this store | Run `install` with the same `--config` |
| `unknown setting …` | A name is misspelled | Compare it with [All settings](#all-settings) |
| `a server already uses …` | Another server runs with the same `data` | Stop it, or give this one its own `data` |
| `The SS14 launcher cannot join: files.client_zip is not set` | No client archive | [Build it](#prepare-the-client-archive) |
| Players cannot connect, you can | The address is local or a port is closed | Check `address`, the firewall and the router for UDP and TCP |
| Players see the server but the connection fails | Only TCP is open | Open UDP too |
| `unsafe or oversized file` | A trust file can be read by other accounts, or belongs to another one | Unpack the host again as the account that runs it |

## All settings

| Section | Setting | Default | Meaning |
| --- | --- | --- | --- |
| `[server]` | `name` | `Crucible Station` | Name shown to players |
| | `description` | `Space Station 14 on Crucible Core.` | Text shown by the launcher |
| | `address` | `127.0.0.1` | IP address to listen on |
| | `port` | `1212` | UDP port; with a client archive also TCP |
| | `max_players` | `30` | Connections at the same time, 1 to 256; the shift has 30 places |
| | `max_connections_per_address` | `8` | Connections from one address, and client downloads to it |
| | `new_connections_per_minute` | `3` | New connections from one address in a minute |
| `[game]` | `mode` | `shift` | See [Game mode](#game-mode) |
| | `antagonists` | `random` | See [Antagonists](#antagonists) |
| | `lobby_seconds` | `120` | Length of the lobby, 5 to 3600 |
| | `round_seconds` | `3600` | Longest shift, 60 to 86400 |
| | `seed` | none | A number repeats the same random choices; without it every start differs |
| `[files]` | `store` | `store` | Directory of installed packages |
| | `data` | `data` | Directory of profiles and the lock file |
| | `client_zip` | empty | Client archive for the launcher |
| `[log]` | `level` | `info` | `error`, `warn`, `info` or `debug` |
| | `tick_history` | `false` | Keep tick timings in `data/ticks.sqlite` |

## Terms

- [Host distribution](glossary.md#host-distribution), [package](glossary.md#package) and [store](glossary.md#store)
- [Profile](glossary.md#profile) — what the setting `mode` selects.

## See also

- [Quickstart](02-quickstart.md) — verify, install and start.
- [How to play](game/how-to-play.md) — send this page to your players.
- [The operator](handbook/01-operator.md) — recovery, the admin console and scenarios.
- [Runner and installer options](reference/runner-cli.md) — the test bench behind the server command.
