//! `station.hud` 1.0 records for CWP peers of the Station's own client:
//! the appearance of visible entities, and the body, hands and alerts of the controlled
//! entity, the role briefing and chat lines.
//!
//! Everything is computed from the authoritative world at send time. Owner records are built only for the
//! entity controlled by the player session (`Players`), and go only into its snapshot.
//! The LLM flag is a session mark of an agent seat (`presentation_badge`), set by the agent seat registry
//! when seating; the flag does not set the text of replies.

use crucible_comms::{CommsDelivery, CommsRequest, MessageAuthor, MessageKind, SpeechMode};
use crucible_core_states::{detained_status, stun_status};
use crucible_cwp_state::station_hud::{
    ActiveHand, Alert, AlertKind, Appearance, Body, Briefing, ChatLine, ChatSend, EntityKind,
    HandsView, HeldItem, LOCAL_CHANNEL, MobState, OwnerHud, canonical_alerts,
};
use crucible_damage::{DamageCatalog, Damageable};
use crucible_ecs::{EntityUid, NetEntity, World};
use crucible_environment::{EnvironmentExposure, ExposureCondition, RangeState};
use crucible_interaction::Hands;
use crucible_items::{Item, equipped_item};
use crucible_physics::BodyType;
use crucible_physics::ecs::Physics;
use crucible_players::{ConnectionId, NetUserId, Players};
use crucible_replication::PresentationName;
use crucible_roles::{AdmissionContext, character_info, role_department};
use crucible_status::ActiveStatuses;
use crucible_substances::Metabolism;
use crucible_vitals::{VitalState, Vitals, blood_status};

/// Mark of an LLM seat session (`agent_round`).
pub(crate) const LLM_BADGE: &str = "LLM";
const LEFT_HAND: &str = "left";
const RIGHT_HAND: &str = "right";
const SATIETY: &str = "Satiety";
const THIRST: &str = "Thirst";
const BLOODLOSS: &str = "Bloodloss";

/// Appearance of an entity for everyone who sees it. An entity without a prototype and without a name (a map, a grid)
/// has no appearance.
pub(crate) fn appearance(world: &World, net: u32) -> Option<Appearance> {
    let uid = world.entity_by_net(NetEntity::from_raw(net))?;
    let prototype = world
        .entity_meta(uid)?
        .prototype()
        .unwrap_or_default()
        .to_owned();
    let session = world
        .resource::<Players>()
        .and_then(|players| players.session(players.user_of(uid)?));
    let name = session
        .map(|session| session.name().to_owned())
        .or_else(|| {
            world
                .get::<PresentationName>(uid)
                .map(|name| name.0.to_string())
        })
        .unwrap_or_default();
    if prototype.is_empty() && name.is_empty() {
        return None;
    }
    let vitals = world.get::<Vitals>(uid);
    let kind = if world.has::<Item>(uid) {
        EntityKind::Item
    } else if vitals.is_some() && world.has::<Hands>(uid) {
        EntityKind::Crew
    } else if vitals.is_some() {
        EntityKind::Creature
    } else if world
        .get::<Physics>(uid)
        .is_some_and(|physics| physics.body_type == BodyType::Static)
    {
        EntityKind::Structure
    } else {
        EntityKind::Other
    };
    Some(Appearance {
        prototype,
        name,
        kind,
        mob_state: vitals.map_or(MobState::Alive, |vitals| mob_state(vitals.state())),
        llm: session.is_some_and(|session| session.presentation_badge() == Some(LLM_BADGE)),
    })
}

/// Owner records for the controlled entity.
pub(crate) fn owner_hud(world: &World, body: EntityUid) -> Option<OwnerHud> {
    let entity = world.net_entity(body)?.raw();
    Some(OwnerHud {
        entity,
        body: body_state(world, body),
        hands: hands(world, body),
        alerts: alerts(world, body),
    })
}

fn mob_state(state: VitalState) -> MobState {
    match state {
        VitalState::Alive => MobState::Alive,
        VitalState::Critical => MobState::Critical,
        VitalState::Dead => MobState::Dead,
    }
}

/// Damage by catalog group in damage units. Blood loss is part of the catalog's `Airloss` group
/// of the Station, but the HUD shows it separately: suffocation is the group without it.
struct DamageGroups {
    total: i64,
    brute: i64,
    burn: i64,
    toxin: i64,
    airloss: i64,
    bloodloss: i64,
}

impl DamageGroups {
    fn of(world: &World, body: EntityUid) -> Self {
        let Some(damage) = world.get::<Damageable>(body) else {
            return Self {
                total: 0,
                brute: 0,
                burn: 0,
                toxin: 0,
                airloss: 0,
                bloodloss: 0,
            };
        };
        let catalog = world.resource::<DamageCatalog>();
        let group = |id: &str| {
            catalog
                .and_then(|catalog| catalog.group_total(id, damage))
                .map_or(0, |amount| i64::from(amount.raw()))
        };
        let bloodloss = i64::from(damage.damage().amount(BLOODLOSS).raw());
        let blood_in_airloss = catalog
            .and_then(|catalog| catalog.types_in_group("Airloss"))
            .is_some_and(|mut types| types.any(|id| id == BLOODLOSS));
        let airloss = group("Airloss") - if blood_in_airloss { bloodloss } else { 0 };
        Self {
            total: i64::from(damage.total().raw()),
            brute: group("Brute"),
            burn: group("Burn"),
            toxin: group("Toxin"),
            airloss,
            bloodloss,
        }
    }
}

/// Hundredths of a damage unit to units.
fn points(raw: i64) -> f64 {
    raw as f64 / 100.0
}

fn body_state(world: &World, body: EntityUid) -> Option<Body> {
    let vitals = world.get::<Vitals>(body)?;
    let damage = DamageGroups::of(world, body);
    // 100 % means no damage, 0 % is the profile's critical-state threshold and beyond.
    let critical = i64::from(vitals.profile().critical_at().raw()).max(1);
    let health = match vitals.state() {
        VitalState::Dead => 0,
        _ => (100 - damage.total.max(0) * 100 / critical).clamp(0, 100),
    };
    Some(Body {
        mob_state: mob_state(vitals.state()),
        health: health as u8,
        brute: points(damage.brute),
        burn: points(damage.burn),
        toxin: points(damage.toxin),
        airloss: points(damage.airloss),
        bloodloss: points(damage.bloodloss),
        bleeding: blood_status(world, body).is_some_and(|blood| blood.bleed_per_step > 0),
    })
}

fn hands(world: &World, body: EntityUid) -> Option<HandsView> {
    let hands = world.get::<Hands>(body)?;
    let held = |slot: &str| {
        if !hands.slots().iter().any(|name| name == slot) {
            return None;
        }
        let item = equipped_item(world, body, slot)?;
        Some(HeldItem {
            entity: world.net_entity(item)?.raw(),
            name: display_name(world, item),
        })
    };
    Some(HandsView {
        active: if hands.active_slot() == RIGHT_HAND {
            ActiveHand::Right
        } else {
            ActiveHand::Left
        },
        left: held(LEFT_HAND),
        right: held(RIGHT_HAND),
    })
}

/// Item name for the player: the presentation label or the prototype.
fn display_name(world: &World, item: EntityUid) -> String {
    world
        .get::<PresentationName>(item)
        .map(|name| name.0.to_string())
        .or_else(|| {
            world
                .entity_meta(item)
                .and_then(|meta| meta.prototype())
                .map(str::to_owned)
        })
        .unwrap_or_default()
}

/// Alerts of the controlled entity in canonical order (`canonical_alerts`):
/// - critical state: 3;
/// - environment (`EnvironmentExposure`): cold and heat 2, low and high pressure 2, no
///   air 3;
/// - toxins by `Toxin` group damage relative to the critical-state threshold: less than
///   a quarter 1, less than half 2, beyond that 3;
/// - hunger (`Satiety`: `Hungry` 1, `Empty` 2) and thirst (`Thirst`: `Thirsty` 1,
///   `Parched` 2), the same thresholds as the Robust thirst alert;
/// - bleeding 2, with low blood volume 3;
/// - stun and restraint 2, by the same statuses as the `ActiveStatuses` serializer.
pub(crate) fn alerts(world: &World, body: EntityUid) -> Vec<Alert> {
    let mut alerts = Vec::new();
    let vitals = world.get::<Vitals>(body);
    if vitals.is_some_and(|vitals| vitals.state() == VitalState::Critical) {
        alerts.push(Alert::new(AlertKind::Critical, 3));
    }
    if let Some(exposure) = world.get::<EnvironmentExposure>(body) {
        exposure_alerts(exposure.condition(), &mut alerts);
    }
    if let Some(vitals) = vitals {
        let toxin = DamageGroups::of(world, body).toxin;
        let critical = i64::from(vitals.profile().critical_at().raw()).max(1);
        if toxin > 0 {
            let severity = if toxin * 4 < critical {
                1
            } else if toxin * 2 < critical {
                2
            } else {
                3
            };
            alerts.push(Alert::new(AlertKind::Toxins, severity));
        }
    }
    if let Some(metabolism) = world.get::<Metabolism>(body) {
        let band = |need: &str| metabolism.need(need).and_then(|state| state.band());
        match band(SATIETY) {
            Some("Hungry") => alerts.push(Alert::new(AlertKind::Hunger, 1)),
            Some("Empty") => alerts.push(Alert::new(AlertKind::Hunger, 2)),
            _ => {}
        }
        match band(THIRST) {
            Some("Thirsty") => alerts.push(Alert::new(AlertKind::Thirst, 1)),
            Some("Parched") => alerts.push(Alert::new(AlertKind::Thirst, 2)),
            _ => {}
        }
    }
    if let Some(blood) = blood_status(world, body)
        && blood.bleed_per_step > 0
    {
        let severity = if blood.low_volume { 3 } else { 2 };
        alerts.push(Alert::new(AlertKind::Bleeding, severity));
    }
    if let Some(statuses) = world.get::<ActiveStatuses>(body) {
        if stun_status(world, statuses).is_some() {
            alerts.push(Alert::new(AlertKind::Stunned, 2));
        }
        if detained_status(world, statuses).is_some() {
            alerts.push(Alert::new(AlertKind::Cuffed, 2));
        }
    }
    canonical_alerts(alerts)
}

fn exposure_alerts(condition: ExposureCondition, alerts: &mut Vec<Alert>) {
    match condition.temperature {
        RangeState::Low => alerts.push(Alert::new(AlertKind::Cold, 2)),
        RangeState::High => alerts.push(Alert::new(AlertKind::Heat, 2)),
        RangeState::Normal => {}
    }
    match condition.pressure {
        RangeState::Low => alerts.push(Alert::new(AlertKind::LowPressure, 2)),
        RangeState::High => alerts.push(Alert::new(AlertKind::HighPressure, 2)),
        RangeState::Normal => {}
    }
    if condition.breathless {
        alerts.push(Alert::new(AlertKind::NoAir, 3));
    }
}

/// The owner's briefing from the role module's character details: the profession and its department,
/// hidden role briefings (`objective`), their goals by line (`steps`) and identifiers
/// (`secret_role`). Without a body in a round, nothing.
pub(crate) fn briefing(
    world: &World,
    user: &NetUserId,
    connection: ConnectionId,
) -> Option<Briefing> {
    let context = AdmissionContext::capture(world, user, connection).ok()?;
    let body = world.resource::<Players>()?.session(user)?.entity()?;
    let info = character_info(world, &context, body).ok()?;
    Some(briefing_from(world, context.round, info))
}

pub(crate) fn briefing_from(
    world: &World,
    round: u32,
    info: crucible_roles::CharacterInfo,
) -> Briefing {
    let department = info
        .job
        .as_deref()
        .and_then(|job| role_department(world, job))
        .unwrap_or_default()
        .to_owned();
    let join = |parts: Vec<&str>, separator| parts.join(separator);
    Briefing {
        job: info.job.clone().unwrap_or_default(),
        department,
        objective: join(
            info.private_roles
                .iter()
                .map(|role| role.briefing.as_str())
                .filter(|text| !text.is_empty())
                .collect(),
            "\n\n",
        ),
        steps: join(
            info.private_roles
                .iter()
                .flat_map(|role| role.objectives.iter().map(String::as_str))
                .collect(),
            "\n",
        ),
        secret_role: join(
            info.private_roles
                .iter()
                .map(|role| role.id.as_str())
                .collect(),
            ", ",
        ),
        round,
    }
}

/// A chat line for a delivery recipient.
pub(crate) fn chat_line(world: &World, delivery: &CommsDelivery) -> ChatLine {
    let channel = match &delivery.kind {
        MessageKind::Say => LOCAL_CHANNEL.to_owned(),
        MessageKind::Whisper => "whisper".to_owned(),
        MessageKind::Emote => "emote".to_owned(),
        MessageKind::Channel(channel) => channel.clone(),
        MessageKind::Announcement => "announcement".to_owned(),
    };
    let (speaker, speaker_entity, llm) = match &delivery.author {
        MessageAuthor::Player { body, name, source } => (
            name.to_string(),
            world.net_entity(*body).map_or(0, NetEntity::raw),
            is_llm(world, &source.user),
        ),
        MessageAuthor::Server { label } => (label.to_string(), 0, false),
        MessageAuthor::ConsoleAnnouncement(author) => {
            (author.name.to_string(), author.console.raw(), false)
        }
    };
    ChatLine {
        channel,
        speaker,
        speaker_entity,
        text: delivery.text.to_string(),
        llm,
        tick: world.current_tick().0,
    }
}

fn is_llm(world: &World, user: &NetUserId) -> bool {
    world
        .resource::<Players>()
        .and_then(|players| players.session(user))
        .is_some_and(|session| session.presentation_badge() == Some(LLM_BADGE))
}

/// Why `ChatSend` did not become speech.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ChatRefusal {
    /// The session has no controlled entity.
    NotControlled,
    /// The sender address is no longer current.
    Stale,
}

/// Regular speech input from the controlled entity: `local` is nearby speech, otherwise the radio channel key.
/// Before control is obtained, the request is not built and speech is not queued.
pub(crate) fn chat_request(
    world: &World,
    user: &NetUserId,
    connection: ConnectionId,
    send: ChatSend,
) -> Result<CommsRequest, ChatRefusal> {
    let body = world
        .resource::<Players>()
        .and_then(|players| players.session(user))
        .and_then(|session| session.entity())
        .ok_or(ChatRefusal::NotControlled)?;
    let source =
        crucible_comms::capture_address(world, user, connection).ok_or(ChatRefusal::Stale)?;
    if source.body != Some(body) {
        return Err(ChatRefusal::NotControlled);
    }
    let mode = if send.is_local() {
        SpeechMode::Say
    } else {
        SpeechMode::Channel(send.channel)
    };
    Ok(CommsRequest {
        source,
        mode,
        text: send.text,
    })
}

#[cfg(all(test, feature = "builtin-station"))]
mod tests {
    use crucible_comms::{CommsEvent, drain_events_for, enqueue};
    use crucible_cwp_state::station_hud::{decode_alerts, encode_alerts};
    use ext_station::expanded_incidents::{IncidentKind, start_incident};

    use super::*;
    use crate::station_agents::tests::{EXPANDED, Stand};

    fn connection(stand: &Stand, user: &NetUserId) -> ConnectionId {
        stand
            .runtime
            .world()
            .resource::<Players>()
            .unwrap()
            .session(user)
            .unwrap()
            .connection()
    }

    fn say(stand: &mut Stand, user: &NetUserId, channel: &str, text: &str) {
        let connection = connection(stand, user);
        let request = chat_request(
            stand.runtime.world(),
            user,
            connection,
            ChatSend {
                channel: channel.into(),
                text: text.into(),
            },
        )
        .unwrap();
        enqueue(stand.world(), request).unwrap();
        stand.runtime.tick();
    }

    fn heard(stand: &mut Stand, user: &NetUserId) -> Vec<ChatLine> {
        drain_events_for(stand.world(), user)
            .into_iter()
            .filter_map(|event| match event {
                CommsEvent::Delivery(delivery) => Some(chat_line(stand.runtime.world(), &delivery)),
                CommsEvent::Rejected { .. } => None,
            })
            .collect()
    }

    /// Scenario "Radio there and back": an engineer speaks on the Engineering channel and the second
    /// engineer hears it, a passenger without a key does not, the sender sees the line once; everyone hears Common,
    /// and neighbors hear local speech.
    #[test]
    fn radio_reaches_key_holders_once_and_local_speech_is_local() {
        let mut stand = Stand::new(EXPANDED);
        let engineer = stand.join("hud-engineer", Some("StationEngineer"));
        let colleague = stand.join("hud-colleague", Some("StationEngineer"));
        let passenger = stand.join("hud-passenger", Some("Passenger"));
        stand.start();
        assert_eq!(stand.job(&engineer).as_deref(), Some("StationEngineer"));
        assert_eq!(stand.job(&colleague).as_deref(), Some("StationEngineer"));
        assert_eq!(stand.job(&passenger).as_deref(), Some("Passenger"));
        for user in [&engineer, &colleague, &passenger] {
            heard(&mut stand, user);
        }

        say(&mut stand, &engineer, "Engineering", "panel S2 is dead");
        let sent = heard(&mut stand, &engineer);
        let received = heard(&mut stand, &colleague);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(received.len(), 1, "{received:?}");
        let line = &received[0];
        assert_eq!(
            (line.channel.as_str(), line.text.as_str(), line.llm),
            ("Engineering", "panel S2 is dead", false)
        );
        assert_eq!(line.speaker, "hud-engineer");
        let body = stand.body(&engineer);
        assert_eq!(
            line.speaker_entity,
            stand.runtime.world().net_entity(body).unwrap().raw()
        );
        assert!(heard(&mut stand, &passenger).is_empty());

        say(&mut stand, &passenger, "Common", "who is in engineering?");
        for user in [&engineer, &colleague, &passenger] {
            let lines = heard(&mut stand, user);
            assert_eq!(lines.len(), 1, "{user}: {lines:?}");
            assert_eq!(lines[0].channel, "Common");
        }

        // A passenger without the Engineering key: the channel reaches no one.
        let connection = connection(&stand, &passenger);
        let request = chat_request(
            stand.runtime.world(),
            &passenger,
            connection,
            ChatSend {
                channel: "Engineering".into(),
                text: "let me in".into(),
            },
        )
        .unwrap();
        let _ = enqueue(stand.world(), request);
        stand.runtime.tick();
        for user in [&engineer, &colleague, &passenger] {
            assert!(heard(&mut stand, user).is_empty(), "{user}");
        }
    }

    /// Scenario "Chat before control": without a body no speech request is built.
    #[test]
    fn chat_before_control_is_refused_without_speech() {
        let mut stand = Stand::new(EXPANDED);
        let user = stand.join("hud-lobby", Some("Passenger"));
        let connection = connection(&stand, &user);
        let send = ChatSend {
            channel: LOCAL_CHANNEL.into(),
            text: "anyone?".into(),
        };
        assert_eq!(
            chat_request(stand.runtime.world(), &user, connection, send.clone()),
            Err(ChatRefusal::NotControlled)
        );
        stand.start();
        let request = chat_request(stand.runtime.world(), &user, connection, send).unwrap();
        assert_eq!(request.mode, SpeechMode::Say);
        assert_eq!(request.source.body, Some(stand.body(&user)));
    }

    /// Environment alerts by exposure state: a cold, thin cell without air gives
    /// cold, low pressure and no air; ordinary air gives nothing.
    #[test]
    fn exposure_maps_to_cold_low_pressure_and_no_air() {
        let mut list = Vec::new();
        exposure_alerts(
            ExposureCondition {
                breathless: true,
                pressure: RangeState::Low,
                temperature: RangeState::Low,
            },
            &mut list,
        );
        assert_eq!(
            canonical_alerts(list),
            [
                Alert::new(AlertKind::NoAir, 3),
                Alert::new(AlertKind::Cold, 2),
                Alert::new(AlertKind::LowPressure, 2),
            ]
        );
        let mut hot = Vec::new();
        exposure_alerts(
            ExposureCondition {
                breathless: false,
                pressure: RangeState::High,
                temperature: RangeState::High,
            },
            &mut hot,
        );
        assert_eq!(
            canonical_alerts(hot),
            [
                Alert::new(AlertKind::Heat, 2),
                Alert::new(AlertKind::HighPressure, 2),
            ]
        );
        let mut calm = Vec::new();
        exposure_alerts(ExposureCondition::default(), &mut calm);
        assert!(calm.is_empty());
    }

    /// Scenario "Depressurization": in a breach of an engineering room the body gets
    /// pressure and air alerts, and they clear after returning to ordinary air.
    #[test]
    fn breach_alerts_appear_and_clear_with_the_air() {
        let mut stand = Stand::new(EXPANDED);
        let engineer = stand.join("hud-vacuum", Some("StationEngineer"));
        let passenger = stand.join("hud-air", Some("Passenger"));
        stand.start();
        let body = stand.body(&engineer);
        let safe = stand
            .runtime
            .world()
            .get::<crucible_map::Transform>(stand.body(&passenger))
            .unwrap()
            .local_position();
        let hud = owner_hud(stand.runtime.world(), body).unwrap();
        let environment = [AlertKind::LowPressure, AlertKind::Cold, AlertKind::NoAir];
        assert!(
            hud.alerts
                .iter()
                .all(|alert| environment.iter().all(|kind| alert.kind != *kind as u16)),
            "{:?}",
            hud.alerts
        );
        let body_state = hud.body.unwrap();
        assert_eq!(
            (body_state.health, body_state.mob_state),
            (100, MobState::Alive)
        );
        assert!(hud.hands.is_some());

        start_incident(stand.world(), IncidentKind::Breach, "engineering").unwrap();
        stand.place(&engineer, crucible_map::Vec2::new(5.5, 25.5));
        let kinds = |stand: &Stand| -> Vec<u16> {
            alerts(stand.runtime.world(), body)
                .iter()
                .map(|alert| alert.kind)
                .collect()
        };
        let condition = |stand: &Stand| {
            stand
                .runtime
                .world()
                .get::<EnvironmentExposure>(body)
                .map(EnvironmentExposure::condition)
        };
        let mut appeared = false;
        for _ in 0..600 {
            stand.runtime.tick();
            if kinds(&stand).contains(&(AlertKind::LowPressure as u16)) {
                appeared = true;
                break;
            }
        }
        assert!(
            appeared,
            "{:?}, exposure {:?}",
            kinds(&stand),
            condition(&stand)
        );
        let mut expected = Vec::new();
        exposure_alerts(condition(&stand).unwrap(), &mut expected);
        for alert in canonical_alerts(expected) {
            assert!(alerts(stand.runtime.world(), body).contains(&alert));
        }
        let encoded = encode_alerts(alerts(stand.runtime.world(), body));
        assert_eq!(
            decode_alerts(&encoded).unwrap(),
            alerts(stand.runtime.world(), body)
        );

        stand.place(&engineer, safe);
        let mut cleared = false;
        for _ in 0..600 {
            stand.runtime.tick();
            if condition(&stand) == Some(ExposureCondition::default())
                && !environment
                    .iter()
                    .any(|kind| kinds(&stand).contains(&(*kind as u16)))
            {
                cleared = true;
                break;
            }
        }
        assert!(
            cleared,
            "{:?}, exposure {:?}",
            kinds(&stand),
            condition(&stand)
        );
    }

    /// Appearance: a player's body is crew with the session name and without the LLM flag; the briefing is the profession and
    /// the owner's department.
    #[test]
    fn appearance_and_briefing_follow_the_authoritative_state() {
        let mut stand = Stand::new(EXPANDED);
        let engineer = stand.join("hud-briefing", Some("StationEngineer"));
        stand.start();
        let body = stand.body(&engineer);
        let world = stand.runtime.world();
        let net = world.net_entity(body).unwrap().raw();
        let look = appearance(world, net).unwrap();
        assert_eq!(
            (look.name.as_str(), look.kind, look.mob_state, look.llm),
            ("hud-briefing", EntityKind::Crew, MobState::Alive, false)
        );
        assert!(!look.prototype.is_empty());
        let connection = connection(&stand, &engineer);
        let briefing = briefing(stand.runtime.world(), &engineer, connection).unwrap();
        assert_eq!(briefing.job, "StationEngineer");
        assert!(!briefing.department.is_empty());
        assert!(briefing.secret_role.is_empty());
        assert!(briefing.round > 0);
    }
}
