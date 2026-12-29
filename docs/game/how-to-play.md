# How to play

This page takes you from an empty launcher to the end of your first shift. It covers joining a server, the lobby,
the controls, talking to others and leaving with the shuttle. You need the official Space Station 14 launcher and an
address of a Crucible Station server.

## On this page

- [Join a server](#join-a-server)
- [In the lobby](#in-the-lobby)
- [Controls](#controls)
- [Talk to others](#talk-to-others)
- [Your first ten minutes](#your-first-ten-minutes)
- [Hurt, dead or stuck](#hurt-dead-or-stuck)
- [Leave with the shuttle](#leave-with-the-shuttle)
- [Chat commands](#chat-commands)
- [Good manners](#good-manners)
- [Terms](#terms)
- [See also](#see-also)

## Join a server

1. Install the launcher from [spacestation14.com](https://spacestation14.com/) and sign in with your Space Station 14
   account. The launcher needs the account, even though the server does not check it. You can create one for free on
   [account.spacestation14.com](https://account.spacestation14.com/).
2. Choose the direct connection and enter the address the server owner gave you, for example
   `ss14://play.example.org:1212`. On the computer that runs the server the address is `ss14://localhost:1212`.
3. Wait for the download. The first connection to a server fetches the game files and can take several minutes. Later
   connections start at once.

If the launcher cannot connect, ask the server owner. The usual causes are listed in
[Host a server](../host-a-server.md#common-problems).

## In the lobby

The lobby shows a countdown to the next shift.

| Button | What it does |
| --- | --- |
| **Customize** | Opens the character window. Set the priority of the jobs you would like on the **Jobs** tab and press **Save**. |
| **Not Ready** / **Ready** | Shows your state; press it to change. Ready players take part in the shift from its start. |
| **Observe** | You watch the current shift without a character. |
| **Options** | Sound, graphics and key settings. |
| **Leave** | Disconnects from the server. |

If a shift is already running, the button is called **Join** and opens the list of free jobs. Late joiners arrive at
Arrivals in the south-east of the station. If the job you wanted is taken at the start, you become a Passenger. The
[jobs page](jobs.md#which-job-to-start-with) helps with the choice.

![The Late Join window with the free jobs of each department, over the lobby.](../assets/station-job-list.png)

*The list of free jobs in a running shift. Crucible Station 0.88.0, shown in the Space Station 14 client. Game art and
interface © Space Station 14 contributors and the original authors listed in the client's resource metadata (including
tgstation, vgstation13 and CEV-Eris contributors), licensed CC BY-SA 3.0. This screenshot is licensed CC BY-SA 3.0.
See [image credits](../IMAGE-CREDITS.md).*

The **Jobs** tab of the character window shows every job of Space Station 14, also those that this game does not have,
such as Clown, Lawyer or Station AI. Choosing one of these has no effect. The [jobs page](jobs.md) lists the real ones.

Other players see your account name and the uniform of your job. The name, the body and the hair from the character
window are not used in this version.

## Controls

These are the default keys of the official client. You can change them under **Options**.

| Action | Key |
| --- | --- |
| Run | `W` `A` `S` `D` |
| Walk slowly | hold `Shift` |
| Use, pick up, open | left mouse button |
| Look closely | `Shift` + left mouse button |
| List of actions for a thing | right mouse button |
| Change the active hand | `X` |
| Use the thing in your hand | `Z` |
| Drop it | `Q` |
| Throw it | `Ctrl` + `Q` |
| Pull something | `Ctrl` + left mouse button |
| Let go | `H` |
| Talk | `T` |
| Menu | `F10` |

You have two hands. Most work is done like this: take a tool into the active hand, stand next to the machine and click
it. With an empty hand you press buttons and take things out. Some actions take a moment, and moving interrupts them.

The client has a built-in guide. It describes the full Space Station 14, so many machines and recipes in it do not
exist here. For this game use the [jobs page](jobs.md) and the [mechanics](../mechanics/README.md).

## Talk to others

Press `T`, type and press Enter. People near you hear it. `Tab` in the chat line changes the channel.

| You type | Who hears it |
| --- | --- |
| `Hello` | people nearby |
| `;Hello` | the whole crew, on the common radio channel |
| `:e Hello` | Engineering |
| `:m Hello` | Medical |
| `:s Hello` | Security |
| `:u Hello` | Cargo |
| `:v Hello` | Service |
| `:c Hello` | Command |

The radio needs a headset with the right key. Your headset has the common key and, in a department, the key of that
department. The heads of departments have the Command key instead. A Passenger has the common channel only.

## Your first ten minutes

1. Look closely at things around you with `Shift` and a left click, and open your backpack.
2. Find your place of work. If you were ready at the start, you stand next to it already. From Arrivals, follow the
   corridor west.
3. Say hello on the radio: `;Passenger here, who needs a hand?` works better than silence.
4. Do one task from the [jobs page](jobs.md) from start to end.
5. Then find out who needs the result: the patient, the kitchen or the Quartermaster.

If a door does not open, your ID card has no access to it. Ask someone inside, or ask the Head of Personnel.

## Hurt, dead or stuck

- **Hurt.** Go to Medical, or call for help with `;` and say where you are.
- **Unconscious.** You cannot act, but others can still save you.
- **Dead.** You leave the body and watch. The Medical department may bring you back. There is no other return during
  this shift; the next one starts fresh.
- **Disconnected.** Connect again under the same name.
- **A part to play after death.** Some shifts offer observers a new part at Arrivals. Click the offer to take it.

## Leave with the shuttle

The evacuation shuttle is announced to everyone. When it has docked, go to the evacuation dock, a room in the
north-east of the station. A small button with a blue light stands at its east wall: this is the gangway. Walk
right up to it and click it, and you are on board. From two steps away nothing happens. One person boards at a time,
and the cabin is small, so step aside once you are in. When the shuttle leaves, those on board have
escaped and the shift ends for everybody.

![A janitor beside a small button with a blue light at the east wall of a large room. The chat says that the shuttle has docked.](../assets/station-grand-evacuation.png)

*The evacuation dock with the gangway button. Crucible Station 0.88.0, shown in the Space Station 14 client. Game art
and interface © Space Station 14 contributors and the original authors listed in the client's resource metadata
(including tgstation, vgstation13 and CEV-Eris contributors), licensed CC BY-SA 3.0. This screenshot is licensed
CC BY-SA 3.0. See [image credits](../IMAGE-CREDITS.md).*

The results show how the shift ended and who had a hidden role. Then the lobby opens again.

## Chat commands

Open the console with the key to the left of `1` and type a command.

| Command | What it does |
| --- | --- |
| `toggleready` | Ready or not ready |
| `observe` | Watch without a character |
| `roleconsent true` | You agree to receive a hidden role in the modes that ask for it |
| `roleconsent false` | You take the agreement back |
| `ooc <text>` | Speak to everyone as a player, not as your character |

Some [antagonist modes](modes.md) pick only players who gave their consent. Without it you never get such a role.

## Good manners

- Hidden roles are secret until the results. Do not reveal them in `ooc`.
- Hurting others without a reason in the story spoils the shift for them. The server owner's rules decide.
- New players make mistakes. Tell them how it works before you call Security.

## Terms

- [Observer](../mechanics/rounds-and-profiles.md#observer) — somebody who watches the shift without a character.
- [Round](../glossary.md#round) — one game from lobby to results, called a shift here.

## See also

- [The game](README.md)
- [Jobs](jobs.md)
- [Antagonist modes](modes.md)
- [Crew and access](../mechanics/crew-and-access.md)
- [Host a server](../host-a-server.md)
