# Comms

This page covers speech, department radio, the communications console and the PDA. Speech and radio run through
the `comms` module, which decides on the server who may send, who may hear and whether a relay carries the
message. Radio is installed in every Grand profile. Console announcements and the evacuation call are enabled in
the profiles that end by evacuation. The PDA is installed in the ordinary shift.

## On this page

- [Speech](#speech)
- [Department radio](#department-radio)
- [Announcements and evacuation call](#announcements-and-evacuation-call)
- [PDA](#pda)
- [Terms](#terms)
- [See also](#see-also)

## Speech

**What players do.** Players say, whisper and emote. Nearby players on the same map read it.

**Rules that matter.**

| Mode | Radius |
| --- | --- |
| `Say` | 9 |
| `Whisper` | 2 |
| `Emote` | 9 |

- The server fixes the speaker's identity from the session and its body. A player cannot speak for another body.
- The `default` speech policy allows up to 1000 characters per message and 10 messages per 60 ticks.
- A refused message goes back only to the sender. Nobody else sees it.
- Out-of-character chat stays separate from in-game speech, and players in the lobby still get it.

**Configuration.** `speechMode` (`radius`) and `speechPolicy` (`maxCharacters`, `maxMessages`, `windowTicks`) in
[`grand-prototypes.yml`](../../plugin-source/content/station-plugin/package/grand-prototypes.yml).

**Profiles.** All profiles.

**Tested by.** No scenario of its own. K-61 uses speech as its control.

## Department radio

**What players do.** Players talk on department channels through their headset. A channel works only with the
right encryption key. When the engineering relay loses power, engineering radio goes silent.

**Rules that matter.**

- The package has 7 channels: Common, Command, Engineering, Medical, Security, Supply and Service.
- Each channel has a transmit and a receive policy. Common uses `StationCommonTx` and `StationCommonRx`.
  Engineering uses `StationEngineeringTx` and `StationEngineeringRx`. The other five use `StationDepartmentTx`
  and `StationDepartmentRx`.
- The headset sits in the `ears` slot. Keys go into its key slots; a role's kit lists them in
  `equipmentContents`, for example a common key and a medical department key for the Medical Doctor.
- The Engineering channel runs through a powered relay. The map's engineering repeater serves as that relay. With
  no power, no route exists and the message is not delivered.
- Each session gets a message at most once, even if two routes exist.

**Configuration.** `commsChannel` (`transmit`, `receive`), the role kits, and the headset, key and relay entity
prototypes.

**Profiles.** All Grand profiles.

**Tested by.** K-61, on `greenshift`.

## Announcements and evacuation call

**What players do.** The Captain opens the communications console, writes a station announcement and calls the
evacuation shuttle. Where the docking shuttle serves the round, as in `shift`, a call is final.

**Rules that matter.**

- Announcements need the Captain role and an ID card with `Command` access.
- An announcement is at most 512 bytes. The console waits 300 ticks between announcements
  (`announcementCooldownTicks` on `ComputerComms`).
- The player must be within 2.0 of the console.
- A call starts the evacuation countdown of the preset (`evacuationTicks`). In `shift`, `evacuation`, `zombie` and
  `outbreak` the console refuses a recall: "The evacuation shuttle is committed." In other profiles a recall cancels
  the countdown before the deadline tick; at the deadline the result is recorded and the recall is refused.
- In zombie profiles, a player who has turned cannot operate the console.

**Configuration.** `announcementCooldownTicks` on the `StationEmergencyConsole` component and `evacuationTicks` in
[`grand-preset.yml`](../../plugin-source/content/station-plugin/package/grand-preset.yml).

**Profiles.** Console commands are enabled in `shift`, `greenshift`, `evacuation`, `zombie` and `outbreak`.

**Tested by.** K-62, on `greenshift`.

## PDA

**What players do.** Players send messages from their PDA. The messaging cartridge belongs to its owner.

**Rules that matter.** The cartridge sits in the PDA's `messaging-cartridge` slot. The PDA site shares cells with
the construction yard; when the PDA
scenario runs alone, the yard is not installed. In the shift the PDAs lie on their own cells next to the yard.

**Profiles.** `shift`.

**Tested by.** K-64 (PDA messaging and cartridge).

## Terms

- [Preset](../glossary.md#preset) — the round definition a profile selects, including `evacuationTicks`.
- [Prototype](../glossary.md#prototype) — a data record in the package, such as a channel.
- [Acceptance scenario](../glossary.md#acceptance-scenario) — a scripted server run with an ID such as K-61.

## See also

- [Mechanics map](README.md)
- [Rounds and profiles](rounds-and-profiles.md#evacuation-shuttle)
- [Security](security.md#alert-levels)
- [Module reference](../reference/modules.md)
