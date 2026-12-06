//! In-process stands of `station.round` 1.0: the round state, the chronicle and the results of
//! StationExpanded and StationExpandedCovert sessions.

use std::collections::BTreeMap;

use crucible_cwp::message::MessageCodec;
use crucible_cwp::record::Value;
use crucible_cwp_state::station_hud::endpoint_schema;
use crucible_cwp_state::station_interact::{Intent, IntentKind};
use crucible_cwp_state::station_round::{
    MAX_EVENTS, ROUND_DEPARTMENT, ROUND_EVENT, ROUND_OBJECTIVE, ROUND_PERSONAL, ROUND_PLAYER,
    ROUND_RESULT, ROUND_STATE, end_reason, event_kind,
};
use crucible_loop::RoundEnded;
use crucible_map::Vec2;
use crucible_players::{ConnectionId, Players};
use crucible_replication::OutgoingUpdates;
use crucible_roles::RoleHub;
use ext_station::expanded::StationPowerPanel;
use ext_station::expanded_incidents::{IncidentKind, start_incident};

use super::*;
use crate::cwp_interact;
use crate::station_agents::tests::{EXPANDED, Stand};

const NEAR_PANEL_S2: Vec2 = Vec2::new(2.5, 27.5);

/// A CWP-like session of the stand: its `station.round` state and every message it was given.
struct Session {
    user: NetUserId,
    peer: RoundPeer,
    sequence: u32,
    received: Vec<(&'static str, Vec<Value>)>,
}

impl Session {
    fn new(user: &NetUserId) -> Self {
        Self {
            user: user.clone(),
            peer: RoundPeer::default(),
            sequence: 0,
            received: Vec::new(),
        }
    }

    /// What the server loop queues for this session on one tick (`cwp::send_round_messages`).
    fn pump(&mut self, stand: &Stand) {
        let world = stand.runtime.world();
        let rounds = stand.runtime.rounds();
        let board = board(world, rounds);
        self.peer.note_control(world, rounds, &self.user);
        if let Some(state) = board.changed(world, &self.peer) {
            self.received.push((ROUND_STATE, state.values()));
            self.peer.state_sent(&board);
        }
        if let Some(results) = pending_results(world, rounds, &self.user, &self.peer) {
            self.received.extend(results.messages());
            self.peer.results_sent(results.header.round);
        }
    }

    fn states(&self) -> Vec<RoundState> {
        self.received
            .iter()
            .filter(|(name, _)| *name == ROUND_STATE)
            .map(|(_, values)| RoundState::decode(values).unwrap())
            .collect()
    }

    fn connection(&self, stand: &Stand) -> ConnectionId {
        stand
            .runtime
            .world()
            .resource::<Players>()
            .unwrap()
            .session(&self.user)
            .unwrap()
            .connection()
    }

    fn intent(&mut self, stand: &mut Stand, kind: IntentKind) {
        self.sequence += 1;
        let intent = Intent {
            tick: stand.runtime.world().current_tick().0,
            sequence: self.sequence,
            kind,
        };
        let connection = self.connection(stand);
        cwp_interact::receive_intent(stand.world(), &self.user, connection, intent).unwrap();
    }

    /// The results of the round the session received, through the schema and the strict readers.
    fn results(&self, messages: &MessageCodec<'_>) -> RoundResults {
        let mut results = RoundResults::default();
        for (name, values) in &self.received {
            let encoded = messages.encode(name, values).unwrap();
            let values = messages
                .decode(encoded.channel, &encoded.payload)
                .unwrap()
                .values;
            match *name {
                ROUND_RESULT => results.header = RoundResult::decode(&values).unwrap(),
                ROUND_PLAYER => results.players.push(RoundPlayer::decode(&values).unwrap()),
                ROUND_OBJECTIVE => results
                    .objectives
                    .push(RoundObjective::decode(&values).unwrap()),
                ROUND_EVENT => results.events.push(RoundEvent::decode(&values).unwrap()),
                ROUND_DEPARTMENT => results
                    .departments
                    .push(RoundDepartment::decode(&values).unwrap()),
                ROUND_PERSONAL => results.personal = Some(RoundPersonal::decode(&values).unwrap()),
                _ => {}
            }
        }
        results
    }
}

/// One server tick, then the round messages of every session.
fn tick(stand: &mut Stand, sessions: &mut [&mut Session]) {
    stand.runtime.tick();
    let _ = stand
        .world()
        .resource_mut::<OutgoingUpdates>()
        .map(OutgoingUpdates::drain);
    for session in sessions.iter_mut() {
        session.pump(stand);
    }
}

fn ticks(stand: &mut Stand, sessions: &mut [&mut Session], count: usize) {
    for _ in 0..count {
        tick(stand, sessions);
    }
}

fn panel_s2(stand: &Stand) -> EntityUid {
    let world = stand.runtime.world();
    world
        .entities()
        .into_iter()
        .find(|&uid| {
            world
                .get::<StationPowerPanel>(uid)
                .is_some_and(|panel| panel.sector() == "S2")
        })
        .expect("the S2 panel")
}

fn hub(stand: &Stand) -> EntityUid {
    stand
        .runtime
        .world()
        .query::<RoleHub>()
        .into_snapshot()
        .into_iter()
        .next()
        .expect("the round's role hub")
}

#[test]
fn chronicle_and_result_keys_match_the_contract() {
    use crucible_rounds::chronicle::{end_reason as ended, kind};
    assert_eq!(chronicle::MAX_EVENTS, MAX_EVENTS);
    for key in [
        kind::INCIDENT_STARTED,
        kind::INCIDENT_RESOLVED,
        kind::EVACUATION_CALLED,
        kind::EVACUATION_RECALLED,
        kind::EVACUATION_ARRIVED,
        kind::EVACUATION_DEPARTED,
        kind::DEATH,
        kind::REVIVAL,
        kind::ALERT_CHANGED,
        kind::ROLE_REVEALED,
        kind::ROUND_ENDED,
    ] {
        assert!(event_kind::ALL.contains(&key), "{key}");
    }
    for key in [
        ended::TIMER,
        ended::EVACUATION,
        ended::RULE,
        ended::ADMIN,
        ended::EMPTY,
    ] {
        assert!(end_reason::ALL.contains(&key), "{key}");
    }
    for key in [
        outcome::CREW_EVACUATED,
        outcome::CREW_STRANDED,
        outcome::STATION_LOST,
        outcome::SHIFT_ENDED,
        outcome::NO_CREW,
        metric::OUTAGES_RESOLVED,
        metric::CREW_ALIVE,
    ] {
        assert!(valid_key(key), "{key}");
    }
}

/// Scenario «Round state and results on StationExpanded»: the S2 outage and its repair reach the
/// chronicle with the engineer's name, the evacuation call changes the round state, a death is
/// written, and the end of the round gives every session its results once: chronicle, players
/// with its own row, departments and the participant's own statistics.
#[test]
fn expanded_round_results_carry_the_chronicle_players_departments_and_own_statistics() {
    let mut stand = Stand::new(EXPANDED);
    let engineer = stand.join("results-engineer", Some("StationEngineer"));
    let passenger = stand.join("results-passenger", Some("Passenger"));
    let mut alpha = Session::new(&engineer);
    let mut beta = Session::new(&passenger);
    alpha.pump(&stand);
    let lobby = alpha.states();
    assert_eq!(
        lobby.len(),
        1,
        "the state is sent when the session is accepted"
    );
    assert_eq!(
        (lobby[0].phase, lobby[0].elapsed, lobby[0].evac_phase),
        (RoundStage::Lobby, 0, EvacuationStage::None)
    );
    stand.start();
    ticks(&mut stand, &mut [&mut alpha, &mut beta], 2);
    let running = alpha.states().pop().unwrap();
    assert_eq!(
        (
            running.phase,
            running.round,
            running.alert_level.as_str(),
            running.evac_phase
        ),
        (
            RoundStage::Running,
            stand.runtime.rounds().round(),
            "",
            EvacuationStage::None
        )
    );
    let sent = alpha.received.len();
    ticks(&mut stand, &mut [&mut alpha, &mut beta], 40);
    assert_eq!(
        alpha.received.len(),
        sent,
        "an unchanged state is not repeated"
    );

    // The S2 outage and its repair by the engineer.
    start_incident(stand.world(), IncidentKind::Outage, "S2").unwrap();
    let panel = panel_s2(&stand);
    let panel_net = cwp_interact::net(stand.runtime.world(), panel);
    stand.place(&engineer, NEAR_PANEL_S2);
    ticks(&mut stand, &mut [&mut alpha, &mut beta], 2);
    alpha.intent(
        &mut stand,
        IntentKind::OpenStorage {
            slot: "back".into(),
        },
    );
    ticks(&mut stand, &mut [&mut alpha, &mut beta], 3);
    let body = stand.body(&engineer);
    let pack = cwp_interact::owner_interact(stand.runtime.world(), body)
        .and_then(|owner| owner.pack)
        .expect("a worn backpack");
    let screwdriver = pack
        .items
        .iter()
        .find(|item| {
            cwp_interact::entity(stand.runtime.world(), item.entity).is_some_and(|uid| {
                stand
                    .runtime
                    .world()
                    .entity_meta(uid)
                    .and_then(|meta| meta.prototype())
                    == Some("Screwdriver")
            })
        })
        .expect("a screwdriver in the backpack")
        .entity;
    alpha.intent(
        &mut stand,
        IntentKind::TakeStored {
            storage: pack.storage,
            item: screwdriver,
        },
    );
    ticks(&mut stand, &mut [&mut alpha, &mut beta], 3);
    alpha.intent(
        &mut stand,
        IntentKind::Use {
            target: panel_net,
            parent: 0,
            x: 0.0,
            y: 0.0,
        },
    );
    let restored = (0..600).any(|_| {
        tick(&mut stand, &mut [&mut alpha, &mut beta]);
        stand
            .runtime
            .world()
            .get::<StationPowerPanel>(panel)
            .is_some_and(StationPowerPanel::operational)
    });
    assert!(restored, "the engineer restores the S2 panel");
    ticks(&mut stand, &mut [&mut alpha, &mut beta], 3);
    let lines: Vec<_> = chronicle::chronicle(stand.runtime.world())
        .unwrap()
        .entries()
        .map(|entry| (entry.kind, entry.subject.clone(), entry.detail.clone()))
        .collect();
    assert_eq!(
        lines,
        [
            ("incident-started", String::new(), "S2".to_owned()),
            (
                "incident-resolved",
                "results-engineer".to_owned(),
                "S2".to_owned()
            ),
        ]
    );

    // The evacuation call changes the round state of every session.
    let round = stand.runtime.rounds().round();
    let hub = hub(&stand);
    crucible_rounds::request_evacuation(stand.world(), round, hub).unwrap();
    ticks(&mut stand, &mut [&mut alpha, &mut beta], 2);
    for session in [&alpha, &beta] {
        let called = session.states().pop().unwrap();
        assert_eq!(called.evac_phase, EvacuationStage::Called, "{called:?}");
        assert!(called.evac_in > 0, "{called:?}");
    }

    // A death is written with the character's name.
    let victim = stand.body(&passenger);
    crucible_vitals::kill(stand.world(), victim);
    ticks(&mut stand, &mut [&mut alpha, &mut beta], 2);
    assert!(
        alpha.received.iter().all(|(name, _)| *name == ROUND_STATE),
        "nothing but the round state before the end"
    );

    stand.runtime.rounds_mut().request_end("stand");
    ticks(&mut stand, &mut [&mut alpha, &mut beta], 2);
    assert_eq!(stand.runtime.rounds().phase(), RoundPhase::PostRound);
    let ended = alpha.states().pop().unwrap();
    assert_eq!(ended.phase, RoundStage::Ended);
    assert!(ended.lobby_in > 0 && ended.elapsed > 0, "{ended:?}");

    let (schema, ids) = endpoint_schema(false).unwrap();
    let messages = MessageCodec::new(&schema, &ids, 8192, 8192).unwrap();
    let mine = alpha.results(&messages);
    let theirs = beta.results(&messages);
    let rank = |name: &str| {
        [
            ROUND_RESULT,
            ROUND_PLAYER,
            ROUND_OBJECTIVE,
            ROUND_EVENT,
            ROUND_DEPARTMENT,
            ROUND_PERSONAL,
        ]
        .iter()
        .position(|known| *known == name)
    };
    let order: Vec<_> = alpha
        .received
        .iter()
        .filter_map(|(name, _)| rank(name))
        .collect();
    assert!(order.is_sorted(), "{order:?}");
    assert_eq!(order.first(), Some(&0));
    let header = &mine.header;
    assert_eq!(
        (
            header.round,
            header.preset.as_str(),
            header.map.as_str(),
            header.end_reason.as_str(),
            header.outcome.as_str(),
            header.players as usize,
            header.events as usize,
            header.truncated,
        ),
        (
            round,
            EXPANDED,
            "expanded",
            end_reason::ADMIN,
            outcome::SHIFT_ENDED,
            mine.players.len(),
            mine.events.len(),
            false
        )
    );
    assert!(header.duration > 0 && header.lobby_in > 0, "{header:?}");
    let row = |results: &RoundResults, name: &str| {
        results
            .players
            .iter()
            .find(|player| player.name == name)
            .cloned()
            .unwrap_or_else(|| panic!("{name} in {:?}", results.players))
    };
    let me = row(&mine, "results-engineer");
    let them = row(&mine, "results-passenger");
    assert_eq!(
        (
            me.job.as_str(),
            me.role.as_str(),
            me.antagonist,
            me.llm,
            me.you,
            me.fate.as_str()
        ),
        ("StationEngineer", "Crew", false, false, true, fate::STAYED)
    );
    assert_eq!((them.you, them.fate.as_str()), (false, fate::DEAD));
    assert!(row(&theirs, "results-passenger").you);
    assert!(!row(&theirs, "results-engineer").you);
    let kinds: Vec<_> = mine
        .events
        .iter()
        .map(|event| event.kind.as_str())
        .collect();
    assert_eq!(
        kinds,
        [
            event_kind::INCIDENT_STARTED,
            event_kind::INCIDENT_RESOLVED,
            event_kind::EVACUATION_CALLED,
            event_kind::DEATH,
            event_kind::ROUND_ENDED
        ]
    );
    assert!(
        mine.events
            .windows(2)
            .all(|pair| pair[0].at <= pair[1].at && pair[1].index == pair[0].index + 1)
    );
    let resolved = &mine.events[1];
    assert_eq!(
        (resolved.subject.as_str(), resolved.detail.as_str()),
        ("results-engineer", "S2")
    );
    assert!(resolved.text.contains("results-engineer"), "{resolved:?}");
    assert_eq!(mine.events[3].subject, "results-passenger");
    assert_eq!(mine.events[4].detail, end_reason::ADMIN);
    let departments: BTreeMap<_, _> = mine
        .departments
        .iter()
        .map(|line| {
            (
                line.metric.as_str(),
                (line.department.as_str(), line.value, line.total),
            )
        })
        .collect();
    assert_eq!(
        departments,
        BTreeMap::from([
            (metric::OUTAGES_RESOLVED, ("Engineering", 1, 1)),
            (metric::CREW_ALIVE, ("Medical", 1, 2)),
        ])
    );
    let personal = mine.personal.clone().expect("a participant's own record");
    assert_eq!((personal.repairs, personal.uplink_spent), (1, 0));
    assert!(personal.played > 0 && personal.played <= header.duration);
    assert_eq!(theirs.personal.as_ref().map(|own| own.repairs), Some(0));

    // The results go once: more ticks and a repeated end event send nothing more.
    let received = (alpha.received.len(), beta.received.len());
    let lines = chronicle::chronicle(stand.runtime.world())
        .unwrap()
        .entries()
        .len();
    let summary = stand.runtime.rounds().last_summary().unwrap().clone();
    stand.world().raise_broadcast(&mut RoundEnded { summary });
    ticks(&mut stand, &mut [&mut alpha, &mut beta], 5);
    assert_eq!((alpha.received.len(), beta.received.len()), received);
    assert_eq!(
        chronicle::chronicle(stand.runtime.world())
            .unwrap()
            .entries()
            .len(),
        lines
    );
}

/// Scenario «Hidden roles stay hidden until the end» on StationExpandedCovert: no session receives
/// anything but the round state while the round runs, and no message names the saboteur; after the
/// end every session sees the saboteur's role and objective.
#[test]
fn covert_saboteur_is_hidden_until_the_end_and_revealed_in_every_session_results() {
    use ext_station::expanded::COVERT_PRESET;
    use ext_station::expanded_antagonists::{ROLE_NAME, saboteurs, set_lobby_consent};

    let mut stand = Stand::new(COVERT_PRESET);
    let crew = [
        ("covert-captain", "Captain"),
        ("covert-engineer", "StationEngineer"),
        ("covert-doctor-a", "MedicalDoctor"),
        ("covert-doctor-b", "MedicalDoctor"),
        ("covert-chemist", "Chemist"),
        ("covert-cargo", "CargoTechnician"),
    ];
    let users: Vec<_> = crew
        .iter()
        .map(|(name, job)| stand.join(name, Some(job)))
        .collect();
    let mut sessions: Vec<_> = users.iter().map(Session::new).collect();
    let volunteer = users[1].clone();
    let connection = sessions[1].connection(&stand);
    set_lobby_consent(stand.world(), &volunteer, connection, true).unwrap();
    stand.start();
    let round = stand.runtime.rounds().round();
    let assigned: Vec<_> = saboteurs(stand.runtime.world(), round)
        .into_iter()
        .map(|saboteur| saboteur.user)
        .collect();
    assert_eq!(assigned, std::slice::from_ref(&volunteer));

    let mut refs: Vec<&mut Session> = sessions.iter_mut().collect();
    ticks(&mut stand, &mut refs, 60);
    let names_the_role = |values: &[Value]| {
        values.iter().any(
            |value| matches!(value, Value::Text(text) if text.to_lowercase().contains(ROLE_NAME)),
        )
    };
    for session in refs.iter() {
        assert!(
            !session.received.is_empty()
                && session
                    .received
                    .iter()
                    .all(|(name, values)| *name == ROUND_STATE && !names_the_role(values)),
            "{} received more than the round state before the end",
            session.user
        );
        assert!(
            pending_results(
                stand.runtime.world(),
                stand.runtime.rounds(),
                &session.user,
                &session.peer
            )
            .is_none()
        );
    }

    stand.runtime.rounds_mut().request_end("stand");
    ticks(&mut stand, &mut refs, 2);
    let (schema, ids) = endpoint_schema(false).unwrap();
    let messages = MessageCodec::new(&schema, &ids, 8192, 8192).unwrap();
    for session in refs.iter() {
        let results = session.results(&messages);
        assert_eq!(results.players.len(), crew.len(), "{}", session.user);
        let saboteur = results
            .players
            .iter()
            .find(|player| player.name == "covert-engineer")
            .unwrap();
        assert_eq!(
            (
                saboteur.role.as_str(),
                saboteur.antagonist,
                saboteur.you,
                saboteur.job.as_str()
            ),
            (
                "Saboteur",
                true,
                session.user == volunteer,
                "StationEngineer"
            )
        );
        assert!(
            results
                .players
                .iter()
                .filter(|player| player.name != "covert-engineer")
                .all(|player| player.role == "Crew" && !player.antagonist)
        );
        let objective = results
            .objectives
            .iter()
            .find(|objective| objective.player == saboteur.index)
            .expect("the saboteur's objective is revealed");
        assert!(
            objective.key.starts_with("station-expanded-saboteur"),
            "{objective:?}"
        );
        assert!(
            results.header.outcome_text.contains("Hidden objectives"),
            "{}",
            results.header.outcome_text
        );
        assert_eq!(
            results
                .personal
                .as_ref()
                .map(|own| own.objectives_total > 0),
            Some(session.user == volunteer),
            "only the saboteur owns an objective"
        );
    }
}
