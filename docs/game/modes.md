# Antagonist modes

Most of the crew wants a quiet shift. An antagonist does not. For every shift the server picks either a calm shift or
one of six modes, depending on how many players are ready. This page explains the choice, how to volunteer, and what
each side tries to do.

## On this page

- [How a mode is chosen](#how-a-mode-is-chosen)
- [Volunteer for a hidden role](#volunteer-for-a-hidden-role)
- [Calm shift](#calm-shift)
- [Thief](#thief)
- [Changeling](#changeling)
- [Revenant](#revenant)
- [Revolution](#revolution)
- [Space dragon](#space-dragon)
- [Zombie outbreak](#zombie-outbreak)
- [Other modes](#other-modes)
- [Terms](#terms)
- [See also](#see-also)

## How a mode is chosen

| Mode | Ready players, at least | Needs | How the shift can end |
| --- | --- | --- | --- |
| Calm shift | — | — | Shuttle |
| Thief | 5 | A volunteer | Shuttle |
| Changeling | 8 | A volunteer | Shuttle |
| Revenant | 8 | An observer who takes the part | Shuttle |
| Revolution | 10 | A volunteer | A side wins, or shuttle |
| Space dragon | 10 | An observer who takes the part | Shuttle |
| Zombie outbreak | 15 | — | Shuttle, or everyone has turned |

When the shift starts, the server takes all modes that have enough players and volunteers, adds the calm shift, and
picks one with equal chance. It does not announce the choice. A mode that nobody takes part in, for example a dragon
shift without an observer, passes like a calm one.

The owner of the server can also choose one mode for every shift or switch antagonists off. See
[Host a server](../host-a-server.md#antagonists).

## Volunteer for a hidden role

The thief, the changeling and the leader of a revolution are always volunteers. Nobody gets such a role by surprise.

1. In the lobby, open the console with the tilde key (`~`).
2. Enter `roleconsent true` and press Enter.
3. Press Ready as usual.

Your consent is valid for the next shift only. It is an offer, not a promise: the server may pick another mode or
another volunteer. `roleconsent false` takes it back.

If you get a role, the character window shows your briefing and your goal. Your job stays the same, and it is your
cover.

## Calm shift

Everybody works, and the shuttle takes the crew home. Accidents, hunger, an anomaly and other people are enough to
keep a department busy. It is the best shift for learning a job.

## Thief

One volunteer starts with an extraction beacon in hand. The goal is the station's original founding medal, which
stands on display. The thief drops the beacon on the floor at the place named in the briefing, takes the medal and
sends it away with the beacon.

**The crew** can notice the empty display or the person who carries a beacon through the corridor. The results say
whether the medal left the station.

## Changeling

One volunteer is not quite human. With an empty hand the changeling absorbs a sample from a dead crew member, takes
on that person's appearance and evolves a new ability. The controls are in the context menu of the changeling's own
character.

**The crew** should wonder why a dead colleague is walking around. The results list the sample, the disguise and the
ability.

## Revenant

A spirit waits at Arrivals until an observer steps into it. The revenant siphons essence from the living, buys rites
with it and uses them against the station.

**The crew** can destroy the revenant with holy damage. A consecrated staff lies at Arrivals.

## Revolution

One volunteer leads the revolution and starts with a flash in hand. The flash recruits crew members, and every
recruit can help. The leader is never a member of command or security.

| Side | Wins when |
| --- | --- |
| Revolution | Every head of the station is dead or handcuffed |
| Crew | Every revolutionary leader is defeated |

Command and security are protected from recruitment. The leader's briefing names the place where handcuffs and a
baton lie. If neither side has won before the shuttle leaves, the shift ends with the evacuation.
A shift without any member of command cannot be won by the revolution.

## Space dragon

A dragon waits at Arrivals until an observer takes it. The dragon opens carp rifts, and hostile carp hunt whoever is
near.

**The crew** wins by defeating the dragon and sealing its rifts. A rift pike lies at Arrivals. The shift goes on
after the dragon's death.

## Zombie outbreak

Some minutes into the shift one crew member is infected, and the station is warned: "An outbreak has been confirmed.
Avoid contact and evacuate with uninfected crew." A bitten person looks healthy for a short time and then turns. A
turned player enters combat mode and bites with an empty hand.

**The crew** can check people with the medical analyzer, which shows whether somebody is clear, incubating or turned.
Somebody healthy has to reach the shuttle. If everyone turns, the shift ends at once.

A side that wins after the shuttle has been called does not end the shift early: the shuttle leaves first.

## Other modes

The server also has modes that are games of their own, not shifts with all departments: a wizard with a ship, the
xenoborg mothership, the `dynamic` mode on the small Classic map, the `arena` deathmatch and `greenshift`, a calm
station for up to three people. The owner of the server selects them instead of the shift. See
[Antagonists and modes](../mechanics/antagonists-and-modes.md) for their rules and
[Host a server](../host-a-server.md#game-mode) for the setting.

Traitors, nuclear operatives and ninjas are not part of this version.

## Terms

- [Profile](../glossary.md#profile) — the server mode, for example `shift` or `arena`.
- [Round](../glossary.md#round) — one game from lobby to results.

## See also

- [The game](README.md)
- [Jobs](jobs.md)
- [How to play](how-to-play.md)
- [Antagonists and modes](../mechanics/antagonists-and-modes.md) — the exact rules of each mode.
