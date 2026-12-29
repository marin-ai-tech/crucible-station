# The game

Crucible Station is a multiplayer game about one shift on a space station. Up to 30 players take jobs, from the
Captain to the Janitor, and keep the station working until the evacuation shuttle takes them home. Some shifts are
quiet. In others somebody on board has plans of their own. All parts are played by people: the server runs the
rules, the power, the air and the shuttle, but it does not play for anyone.

Players connect with the official Space Station 14 launcher. The rules of this game run on the server, so there is
nothing else to install.

## On this page

- [What the game is about](#what-the-game-is-about) — the idea in short.
- [A shift from start to end](#a-shift-from-start-to-end) — lobby, work, trouble, shuttle, results.
- [The station](#the-station) — the Grand map.
- [What makes a shift interesting](#what-makes-a-shift-interesting) — how the departments depend on each other.
- [Who the game is for](#who-the-game-is-for) — group size and session length.
- [What to expect from this version](#what-to-expect-from-this-version) — its scope and limits.
- [Terms](#terms)
- [See also](#see-also)

## What the game is about

There is no level to finish and no score table. Every player has a job, an ID card and a place where that job is
done. The Chef needs food from Cargo and the greenhouse. Cargo needs the Quartermaster to sign the order. The
greenhouse needs power, and power needs Engineering. When one link breaks, the crew notices, talks on the radio and
fixes it, or blames somebody.

The story of a shift comes from that: from people who have to work together and do not always want to.

## A shift from start to end

1. **Lobby.** Players join, pick the jobs they would like and press Ready. The lobby lasts two minutes by default.
2. **Arrival.** Ready players appear at their work places with a backpack, a headset and an ID card. Someone who was
   not ready, or who joins later, can still enter: as a free job, as a Passenger or as an observer.
3. **Work.** The departments start their equipment and serve the rest of the crew. The [jobs page](jobs.md) says what
   each job can do.
4. **Trouble.** The server may have picked an [antagonist mode](modes.md) for this shift. It does not tell the crew.
   The first sign can be a missing medal, a strange colleague or an outbreak announcement.
5. **Evacuation.** The shuttle is called automatically three minutes before the end of the shift. The Captain can
   call it earlier from the communications console. It docks at the evacuation dock in the north-east of the
   station. Whoever is on board when it leaves has escaped.
6. **Results.** Everyone sees how the shift ended, who escaped and what the hidden roles achieved. After 15 seconds
   the lobby opens again and the next shift can begin. Nobody needs to restart anything.

A shift lasts at most one hour by default. The person who runs the server can change the length of the shift and of
the lobby; see [Host a server](../host-a-server.md).

## The station

The game takes place on **Grand**, a large station with nine sectors: command, security, engineering, medical,
science, cargo, service, civilian and silicon. A corridor connects them, and department doors open only for ID cards
with the right access.

![The Chief Medical Officer in a lit room with a cloning pod, a scanner and two consoles.](../assets/station-grand-medical.png)

*The Chief Medical Officer at work on Grand. Crucible Station 0.88.0, shown in the Space Station 14 client. Game art
and interface © Space Station 14 contributors and the original authors listed in the client's resource metadata
(including tgstation, vgstation13 and CEV-Eris contributors), licensed CC BY-SA 3.0. This screenshot is licensed
CC BY-SA 3.0. See [image credits](../IMAGE-CREDITS.md).*

Three smaller vessels belong to the shift. The evacuation shuttle comes at the end. The freight carrier takes goods
and bounty crates from Cargo. A derelict can be pulled in with the salvage magnet and searched for ore.

## What makes a shift interesting

- **A meal takes three departments.** The Chef orders a pantry packet, the Quartermaster approves it, a telepad
  delivers it, and the Botanist brings the harvest. Only then is there something to cook.
- **Medicine starts in the laboratory.** The Chemist mixes the dose that the doctor injects. Badly hurt people can be
  brought back with epinephrine and a defibrillator, and dead ones can be cloned.
- **Power is never free.** Engineers aim the solar panels, start the contained engine and keep a backup generator for
  the moment when a part of the station goes dark.
- **Science pays off slowly.** Research unlocks a new recipe. An artifact waits to be triggered. An anomaly must stay
  contained, or it escapes.
- **Security has tools and rules.** A baton, handcuffs, a cell with a timer, wanted records and forensic traces make
  an arrest possible without a killing.
- **The radio ties it together.** There is a common channel, and most departments have their own.

![A crew member among girders, sheets of glass and metal, wrenches and machines.](../assets/station-grand-workshop.png)

*Materials and tools for building on Grand. Crucible Station 0.88.0, shown in the Space Station 14 client. Game art
and interface © Space Station 14 contributors and the original authors listed in the client's resource metadata
(including tgstation, vgstation13 and CEV-Eris contributors), licensed CC BY-SA 3.0. This screenshot is licensed
CC BY-SA 3.0. See [image credits](../IMAGE-CREDITS.md).*

## Who the game is for

One person can walk around and try the equipment, but the game needs company. With five players a thief becomes
possible, with ten a revolution, with fifteen a zombie outbreak. The shift has room for 30.

The roles that harm others are part of the game. A server owner who wants calm shifts only can switch them off with
one setting.

## What to expect from this version

Crucible Station 0.88 is a typical, compact version of the genre, not a copy of Space Station 14.

- Every department has working equipment, but usually one site and a few recipes rather than a full catalogue.
- One pantry order can be delivered per shift, so the kitchen cooks one meal from it.
- Station AI, cyborgs and the antimatter engine are not part of the shift.
- A dead character stays dead unless Medical brings them back. There is no respawn during a shift.
- Local out-of-character chat (`looc`) is not supported. Ordinary out-of-character chat works.
- Characters and their settings are kept between shifts, but nothing from one shift changes the next one.

The game was checked with automated players and with the official client running without a person. A long shift with a
full crew of people has not been played yet, so treat balance and timing as a first version.

## Terms

- [Round](../glossary.md#round) — one game from lobby to results, called a shift here.
- [Profile](../glossary.md#profile) — the server mode; ordinary play uses `shift`.
- [Grand](../glossary.md#grand) — the main station map.

## See also

- [How to play](how-to-play.md) — join a server and get through the first shift.
- [Jobs](jobs.md) — all departments and what they do.
- [Antagonist modes](modes.md) — who may threaten the crew.
- [Host a server](../host-a-server.md) — run the game for others.
- [Mechanics](../mechanics/README.md) — the exact rules behind each system.
