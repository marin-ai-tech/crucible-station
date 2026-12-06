//! Project the Station evacuation UI and the public round result into the pinned schema.

use std::fmt::Write as _;

use crucible_ecs::{NetEntity, Tick};
use crucible_loop::ObjectiveOutcome;
use crucible_players::NetUserId;
use crucible_replication::NeutralValue as N;

use crate::client_value::{BuildError, ClientValue as V};
use crate::lobby::{LobbyMessages, WireTime, escape_markup, game_time};
use crate::messages::Outgoing;

pub(crate) const CONSOLE_COMPONENT: &str = "StationEmergencyConsole";
pub(crate) const CONSOLE_STATE: &str =
    "Content.Shared.Communications.CommunicationsConsoleInterfaceState";
pub(crate) const STATION_ALERT_COMPONENT: &str = "StationAlert";
pub(crate) const STATION_ALERT_GRID_COMPONENT: &str = "StationAlertGrid";
pub(crate) const ALERT_LEVEL_STATE: &str =
    "Content.Shared.AlertLevel.AlertLevelComponent+AlertLevelComponent_AutoState";
pub(crate) const STATION_DATA_STATE: &str =
    "Content.Shared.Station.Components.StationDataComponent+StationDataComponent_AutoState";
pub(crate) const STATION_MEMBER_STATE: &str =
    "Content.Shared.Station.Components.StationMemberComponent+StationMemberComponent_AutoState";
const CONSOLE_KEY: &str = "Content.Shared.Communications.CommunicationsConsoleUiKey";
const ROUND_END: &str = "Content.Shared.GameTicking.RoundEndMessageEvent";

pub(crate) fn station_alert_states(
    snapshot: &N,
    controlled: Option<NetEntity>,
) -> Result<[V; 2], BuildError> {
    let level = match snapshot.field("level") {
        Some(N::Str(level)) if level.as_ref() == "green" => "Green",
        Some(N::Str(level)) if level.as_ref() == "red" => "Red",
        _ => return Err(BuildError("StationAlert: invalid level".into())),
    };
    let Some(N::List(grids)) = snapshot.field("grids") else {
        return Err(BuildError("StationAlert: invalid station grids".into()));
    };
    let grids = grids
        .iter()
        .map(|grid| match grid {
            N::Entity(grid) => Ok(V::Int(i64::from(grid.raw()))),
            _ => Err(BuildError("StationAlert: invalid station grid".into())),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let Some(N::List(viewers)) = snapshot.field("alert_viewers") else {
        return Err(BuildError(
            "StationAlert: invalid authorization list".into(),
        ));
    };
    let may_confirm =
        level == "Green" && controlled.is_some_and(|actor| viewers.contains(&N::Entity(actor)));
    let prototype = |id: &str| V::Struct(vec![("Id", V::Str(id.to_owned()))]);
    let levels = if may_confirm {
        vec![prototype("Red")]
    } else {
        Vec::new()
    };
    Ok([
        V::typed(
            STATION_DATA_STATE,
            V::Struct(vec![("Grids", V::List(grids))]),
        ),
        V::typed(
            ALERT_LEVEL_STATE,
            V::Struct(vec![
                ("AvailableAlertLevels", V::List(levels)),
                ("CurrentAlertLevel", prototype(level)),
                ("DefaultAlertLevel", prototype("Green")),
                ("DelayedUntil", V::Null),
                ("IsLevelLocked", V::Bool(!may_confirm)),
            ]),
        ),
    ])
}

pub(crate) fn station_alert_grid_state(snapshot: &N) -> Result<V, BuildError> {
    let Some(N::Entity(station)) = snapshot.field("station") else {
        return Err(BuildError("StationAlertGrid: missing station".into()));
    };
    Ok(V::typed(
        STATION_MEMBER_STATE,
        V::Struct(vec![("Station", V::Int(i64::from(station.raw())))]),
    ))
}

pub(crate) fn console_state(
    snapshot: &N,
    controlled: Option<NetEntity>,
    tick_rate: u32,
) -> Result<V, BuildError> {
    let Some(N::List(viewers)) = snapshot.field("viewers") else {
        return Err(BuildError(
            "StationEmergencyConsole: invalid viewers".into(),
        ));
    };
    let viewer = controlled.filter(|entity| viewers.contains(&N::Entity(*entity)));
    let can_announce = match snapshot.field("announcement_viewers") {
        None => false,
        Some(N::List(announcers)) => {
            viewer.is_some_and(|entity| announcers.contains(&N::Entity(entity)))
        }
        Some(_) => {
            return Err(BuildError(
                "StationEmergencyConsole: invalid announcement viewers".into(),
            ));
        }
    };
    let Some(N::Bool(can_call)) = snapshot.field("can_call") else {
        return Err(BuildError(
            "StationEmergencyConsole: missing permission".into(),
        ));
    };
    // A console without the `can_recall` field cannot recall the evacuation.
    let can_recall = match snapshot.field("can_recall") {
        None => false,
        Some(N::Bool(can_recall)) => *can_recall,
        Some(_) => {
            return Err(BuildError(
                "StationEmergencyConsole: invalid recall permission".into(),
            ));
        }
    };
    // The recall right is per viewer (`recall_viewers`): without the field nobody can recall.
    let viewer_may_recall = match snapshot.field("recall_viewers") {
        None => false,
        Some(N::List(recallers)) => {
            viewer.is_some_and(|entity| recallers.contains(&N::Entity(entity)))
        }
        Some(_) => {
            return Err(BuildError(
                "StationEmergencyConsole: invalid recall viewers".into(),
            ));
        }
    };
    let deadline = match snapshot.field("countdown_end") {
        Some(N::Null) => None,
        Some(N::UInt(raw)) => {
            let tick = u32::try_from(*raw)
                .map_err(|_| BuildError("StationEmergencyConsole: invalid deadline tick".into()))?;
            Some(game_time(Tick(tick), tick_rate))
        }
        _ => {
            return Err(BuildError(
                "StationEmergencyConsole: missing deadline".into(),
            ));
        }
    };
    // State 2606 has a single window right, `CanCall`, and the `CountdownStarted` flag. There is no separate
    // recall field in the schema. So during the countdown `CanCall` carries the recall right
    // of this viewer (`can_recall` and a place in `recall_viewers`), and without a countdown it carries the call right.
    // The extension server checks both actions itself, so this assumption only affects
    // the availability of the button in the client.
    let can_act = if deadline.is_some() {
        can_recall && viewer_may_recall
    } else {
        *can_call
    };
    let state = V::typed(
        CONSOLE_STATE,
        V::Struct(vec![
            ("CanAnnounce", V::Bool(can_announce)),
            ("CanBroadcast", V::Bool(false)),
            ("CanCall", V::Bool(can_act)),
            ("CountdownStarted", V::Bool(deadline.is_some())),
            ("ExpectedCountdownEnd", deadline.map_or(V::Null, V::Int)),
        ]),
    );
    Ok(crate::bound_ui::single(
        V::typed(CONSOLE_KEY, V::UInt(0)),
        "CommunicationsConsoleBoundUserInterface",
        2.0,
        viewer,
        Some(state),
    ))
}

pub(crate) struct RoundEndPlayer<'a> {
    pub entity: Option<NetEntity>,
    pub connected: bool,
    pub name: &'a str,
    pub login: &'a str,
    pub public_role: &'a str,
}

/// Overrides for pinned job prototypes whose localization key differs from the usual form.
fn round_end_role_key(role: &str) -> String {
    match role {
        "AtmosphericTechnician" => "job-name-atmostech".into(),
        "CargoTechnician" => "job-name-cargotech".into(),
        "CentralCommandOfficial" => "job-name-centcommoff".into(),
        "ChiefEngineer" => "job-name-ce".into(),
        "ChiefMedicalOfficer" => "job-name-cmo".into(),
        "ERTMedical" => "job-name-ertmedic".into(),
        "HeadOfPersonnel" => "job-name-hop".into(),
        "HeadOfSecurity" => "job-name-hos".into(),
        "MedicalDoctor" => "job-name-doctor".into(),
        "MedicalIntern" => "job-name-intern".into(),
        "Quartermaster" => "job-name-qm".into(),
        "ResearchAssistant" => "job-name-research-assistant".into(),
        "ResearchDirector" => "job-name-rd".into(),
        "SalvageSpecialist" => "job-name-salvagespec".into(),
        "SecurityCadet" => "job-name-cadet".into(),
        "SecurityOfficer" => "job-name-security".into(),
        "StationAi" => "job-name-station-ai".into(),
        "StationEngineer" => "job-name-engineer".into(),
        "TechnicalAssistant" => "job-name-technical-assistant".into(),
        "TramDriver" => "job-name-tram-driver".into(),
        _ => format!("job-name-{}", role.to_ascii_lowercase()),
    }
}

/// Round-end text lines that reveal objective outcomes of the finished round.
///
/// An owned objective is listed only when it names the owner's private role: the owner's
/// login, the role, the objective and the result. Other owned outcomes, such as evacuation,
/// already have their own lines. A shared objective is listed with the objective and the
/// result. The objective is named by its description; without one only the result is shown.
pub(crate) fn objective_reveal(
    objectives: &[ObjectiveOutcome],
    login: impl Fn(&NetUserId) -> String,
) -> String {
    let mut text = String::new();
    for objective in objectives {
        let outcome = if objective.completed {
            "completed"
        } else {
            "failed"
        };
        let result = match &objective.description {
            Some(description) => {
                format!(
                    "Objective: {} \u{2014} {outcome}.",
                    escape_markup(description)
                )
            }
            None if objective.completed => "Objective completed.".to_owned(),
            None => "Objective failed.".to_owned(),
        };
        match (&objective.player, &objective.private_role_name) {
            (Some(owner), Some(role)) => writeln!(
                text,
                "{} was the {}. {result}",
                escape_markup(&login(owner)),
                escape_markup(role)
            ),
            (Some(_), None) => continue,
            (None, _) => writeln!(text, "{result}"),
        }
        .expect("writing to a String");
    }
    text
}

pub(crate) fn round_end(
    lobby: &LobbyMessages,
    tick: Tick,
    round: u32,
    title: &str,
    duration: WireTime,
    text: &str,
    players: &[RoundEndPlayer<'_>],
) -> Result<Outgoing, BuildError> {
    let round = i32::try_from(round)
        .map_err(|_| BuildError("RoundEndMessageEvent: invalid round number".into()))?;
    let count = i32::try_from(players.len())
        .map_err(|_| BuildError("RoundEndMessageEvent: too many players".into()))?;
    let players = players
        .iter()
        .map(|player| {
            V::Struct(vec![
                ("Antag", V::Bool(false)),
                ("Connected", V::Bool(player.connected)),
                ("Observer", V::Bool(false)),
                ("PlayerICName", V::Str(player.name.to_owned())),
                (
                    "PlayerNetEntity",
                    player
                        .entity
                        .map_or(V::Null, |net| V::Int(net.raw().into())),
                ),
                ("PlayerOOCName", V::Str(player.login.to_owned())),
                ("Role", V::Str(round_end_role_key(player.public_role))),
            ])
        })
        .collect();
    lobby.event(
        tick,
        ROUND_END,
        V::Struct(vec![
            ("AllPlayersEndInfo", V::List(players)),
            ("GamemodeTitle", V::Str(title.to_owned())),
            ("PlayerCount", V::Int(count.into())),
            ("RoundDuration", V::Int(duration)),
            ("RoundEndText", V::Str(text.to_owned())),
            ("RoundId", V::Int(round.into())),
            ("RestartSound", V::Null),
        ]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crucible_robust_net::{NetBuffer, NetDeliveryMethod};
    use crucible_schema::{Codec, Schema, WireValue as W};

    use crate::client_value::ValueBuilder;
    use crate::lobby::read_entity_event;

    fn ui_entries(value: &W) -> &[W] {
        let W::Tagged(_, dictionary) = value else {
            panic!("Expected interface dictionary");
        };
        let W::Tagged(_, entries) = dictionary.as_ref() else {
            panic!("Expected interface dictionary array");
        };
        let W::Sequence(Some(entries)) = entries.as_ref() else {
            panic!("Expected interface entries");
        };
        entries
    }

    #[test]
    fn communication_ui_has_a_timed_state_only_for_the_captured_viewer() {
        let schema = Schema::client().unwrap();
        let viewer = NetEntity::from_raw(12);
        let capture = N::Struct(vec![
            ("viewers".into(), N::List(vec![N::Entity(viewer)])),
            ("can_call".into(), N::Bool(false)),
            ("countdown_end".into(), N::UInt(90)),
        ]);
        let convert = |who| -> Vec<W> {
            let ui = console_state(&capture, who, 30).unwrap();
            let wire = ValueBuilder::new(schema)
                .object(crate::bound_ui::STATE, &ui)
                .unwrap();
            let codec = Codec::new(schema);
            let W::Tagged(174, value) = codec
                .decode_root(&codec.encode_root(&wire).unwrap())
                .unwrap()
            else {
                panic!("Expected user interface component state");
            };
            let W::Fields(fields) = *value else {
                panic!("Expected actors, interface data and states");
            };
            fields
        };
        let owner = convert(Some(viewer));
        let other = convert(Some(NetEntity::from_raw(13)));
        let [W::Fields(entry)] = ui_entries(&owner[2]) else {
            panic!("Expected one private communications state");
        };
        assert_eq!(entry[0], W::Tagged(2602, Box::new(W::Number(0))));
        let W::Tagged(2606, state) = &entry[1] else {
            panic!("Expected communications console interface state");
        };
        let time = W::Fields(vec![W::Fields(vec![W::Number(
            (game_time(Tick(90), 30) as u64) << 1,
        )])]);
        assert_eq!(
            state.as_ref(),
            &W::Fields(vec![
                W::Bytes(vec![0]),
                W::Bytes(vec![0]),
                W::Bytes(vec![0]),
                W::Bytes(vec![1]),
                time,
            ]),
        );
        assert!(ui_entries(&other[2]).is_empty());
        assert_ne!(owner[0], other[0]);
        assert_eq!(owner[1], other[1]);
    }

    /// Scenario: "The recall button is available to command": during the countdown the window's `CanCall`
    /// carries the recall right of this viewer (`can_recall` and a place in `recall_viewers`), without a
    /// countdown it carries the call right `can_call`.
    #[test]
    fn countdown_window_carries_the_recall_permission() {
        let schema = Schema::client().unwrap();
        let viewer = NetEntity::from_raw(12);
        let other = NetEntity::from_raw(13);
        let state_of = |who: NetEntity,
                        can_call,
                        can_recall: Option<N>,
                        recallers: Option<Vec<NetEntity>>,
                        countdown_end|
         -> Vec<W> {
            let mut capture = vec![
                (
                    "viewers".into(),
                    N::List(vec![N::Entity(viewer), N::Entity(other)]),
                ),
                ("can_call".into(), N::Bool(can_call)),
                ("countdown_end".into(), countdown_end),
            ];
            capture.extend(can_recall.map(|value| ("can_recall".into(), value)));
            capture.extend(recallers.map(|list| {
                (
                    "recall_viewers".into(),
                    N::List(list.into_iter().map(N::Entity).collect()),
                )
            }));
            let ui = console_state(&N::Struct(capture), Some(who), 30).unwrap();
            let wire = ValueBuilder::new(schema)
                .object(crate::bound_ui::STATE, &ui)
                .unwrap();
            let codec = Codec::new(schema);
            let W::Tagged(174, value) = codec
                .decode_root(&codec.encode_root(&wire).unwrap())
                .unwrap()
            else {
                panic!("Expected user interface component state");
            };
            let W::Fields(fields) = *value else {
                panic!("Expected actors, interface data and states");
            };
            let [W::Fields(entry)] = ui_entries(&fields[2]) else {
                panic!("Expected one private communications state");
            };
            let W::Tagged(2606, state) = &entry[1] else {
                panic!("Expected communications console interface state");
            };
            let W::Fields(state) = state.as_ref() else {
                panic!("Expected communications console fields");
            };
            state.clone()
        };
        let state = |can_call, can_recall, countdown_end| {
            state_of(
                viewer,
                can_call,
                can_recall,
                Some(vec![viewer]),
                countdown_end,
            )
        };
        let flags = |state: &[W]| (state[2].clone(), state[3].clone());
        let (yes, no) = (W::Bytes(vec![1]), W::Bytes(vec![0]));

        let recall = state(false, Some(N::Bool(true)), N::UInt(90));
        assert_eq!(flags(&recall), (yes.clone(), yes.clone()));
        let denied = state(false, Some(N::Bool(false)), N::UInt(90));
        assert_eq!(flags(&denied), (no.clone(), yes.clone()));
        let legacy = state(false, None, N::UInt(90));
        assert_eq!(flags(&legacy), (no.clone(), yes.clone()));
        let call = state(true, Some(N::Bool(false)), N::Null);
        assert_eq!(flags(&call), (yes.clone(), no.clone()));
        let idle = state(false, Some(N::Bool(true)), N::Null);
        assert_eq!(flags(&idle), (no.clone(), no.clone()));

        // "Recall only with its own right": with a shared `can_recall` the recall button is available only
        // to a viewer from `recall_viewers`; another viewer sees the countdown without a recall, and the call follows
        // the shared right. Without the `recall_viewers` field nobody can recall.
        let recallers = Some(vec![viewer]);
        let own = state_of(
            viewer,
            false,
            Some(N::Bool(true)),
            recallers.clone(),
            N::UInt(90),
        );
        assert_eq!(flags(&own), (yes.clone(), yes.clone()));
        let foreign = state_of(
            other,
            false,
            Some(N::Bool(true)),
            recallers.clone(),
            N::UInt(90),
        );
        assert_eq!(flags(&foreign), (no.clone(), yes.clone()));
        let foreign_call = state_of(other, true, Some(N::Bool(false)), recallers, N::Null);
        assert_eq!(flags(&foreign_call), (yes.clone(), no.clone()));
        let unlisted = state_of(viewer, false, Some(N::Bool(true)), None, N::UInt(90));
        assert_eq!(flags(&unlisted), (no.clone(), yes.clone()));
        for invalid in [
            vec![("can_recall", N::UInt(1))],
            vec![
                ("can_recall", N::Bool(true)),
                ("recall_viewers", N::Bool(true)),
            ],
        ] {
            let mut capture = vec![
                ("viewers".into(), N::List(vec![])),
                ("can_call".into(), N::Bool(false)),
                ("countdown_end".into(), N::Null),
            ];
            capture.extend(
                invalid
                    .into_iter()
                    .map(|(name, value)| (name.into(), value)),
            );
            assert!(console_state(&N::Struct(capture), None, 30).is_err());
        }
    }

    #[test]
    fn objective_reveal_names_private_roles_and_escapes_markup() {
        let owner = NetUserId::new("owner");
        let outcome = |player: Option<&NetUserId>,
                       completed,
                       role: Option<&str>,
                       description: Option<&str>| ObjectiveOutcome {
            player: player.cloned(),
            objective: "key".into(),
            completed,
            private_role_name: role.map(str::to_owned),
            description: description.map(str::to_owned),
        };
        let objectives = [
            outcome(Some(&owner), true, None, Some("evacuate")),
            outcome(Some(&owner), true, Some("[bold]saboteur"), None),
            outcome(Some(&owner), false, Some("agent"), None),
            outcome(
                Some(&owner),
                true,
                Some("saboteur"),
                Some("cut the power of sector S2"),
            ),
            outcome(
                Some(&owner),
                false,
                Some("saboteur"),
                Some("deliver the [color=red]brown briefcase to the dormitories"),
            ),
            outcome(None, false, None, None),
            outcome(None, true, None, None),
            outcome(None, false, None, Some("seal the hull breach")),
        ];
        let text = objective_reveal(&objectives, |user| {
            assert_eq!(user, &owner);
            "M2[Captain]\\".to_owned()
        });
        assert_eq!(
            text,
            "M2\\[Captain]\\\\ was the \\[bold]saboteur. Objective completed.\n\
             M2\\[Captain]\\\\ was the agent. Objective failed.\n\
             M2\\[Captain]\\\\ was the saboteur. Objective: cut the power of sector S2 \u{2014} \
             completed.\n\
             M2\\[Captain]\\\\ was the saboteur. Objective: deliver the \\[color=red]brown \
             briefcase to the dormitories \u{2014} failed.\n\
             Objective failed.\n\
             Objective completed.\n\
             Objective: seal the hull breach \u{2014} failed.\n"
        );
        assert!(objective_reveal(&objectives[..1], |_| "Owner".into()).is_empty());
    }

    #[test]
    fn round_result_matches_the_observed_event_shape_and_ordered_channel() {
        let schema = Schema::client().unwrap();
        let lobby = LobbyMessages::new(schema);
        let players = [
            RoundEndPlayer {
                entity: Some(NetEntity::from_raw(11)),
                connected: true,
                name: "Alice",
                login: "a",
                public_role: "Passenger",
            },
            RoundEndPlayer {
                entity: Some(NetEntity::from_raw(12)),
                connected: true,
                name: "Bob",
                login: "b",
                public_role: "Musician",
            },
            RoundEndPlayer {
                entity: Some(NetEntity::from_raw(13)),
                connected: true,
                name: "Doctor",
                login: "doctor",
                public_role: "MedicalDoctor",
            },
            RoundEndPlayer {
                entity: Some(NetEntity::from_raw(14)),
                connected: true,
                name: "Cargo",
                login: "cargo",
                public_role: "CargoTechnician",
            },
        ];
        let outgoing = round_end(
            &lobby,
            Tick(220),
            2,
            "Station",
            50_000_000,
            "Alice evacuated.\nBob stayed behind.",
            &players,
        )
        .unwrap();
        assert_eq!(
            (outgoing.method, outgoing.channel),
            (NetDeliveryMethod::ReliableOrdered, 0)
        );
        let mut packet = NetBuffer::from_bytes(outgoing.data.into_bytes());
        assert_eq!(packet.read_u8().unwrap(), crate::game_state::id::ENTITY);
        let (tick, value) = read_entity_event(&mut packet, schema).unwrap();
        assert_eq!(tick, 220);
        let W::Tagged(2217, value) = value else {
            panic!("Expected RoundEndMessageEvent");
        };
        let W::Fields(fields) = *value else {
            panic!("Expected RoundEndMessageEvent fields");
        };
        assert_eq!(fields.len(), 7);
        assert_eq!(fields[2], W::Number(8));
        assert_eq!(fields[5], W::Number(4));
        assert_eq!(fields[6], W::Null);
        let W::Sequence(Some(rows)) = &fields[0] else {
            panic!("Expected participant outcomes");
        };
        assert_eq!(rows.len(), players.len());
        let builder = crate::client_value::ValueBuilder::new(schema);
        for (row, key) in rows.iter().zip([
            "job-name-passenger",
            "job-name-musician",
            "job-name-doctor",
            "job-name-cargotech",
        ]) {
            let W::Fields(fields) = row else {
                panic!("Expected participant fields");
            };
            assert_eq!(fields.len(), 7);
            assert_eq!(fields[1], W::Bytes(vec![1]));
            assert_eq!(
                fields[6],
                builder
                    .object("System.String", &V::Str(key.into()))
                    .unwrap()
            );
        }
    }
}
