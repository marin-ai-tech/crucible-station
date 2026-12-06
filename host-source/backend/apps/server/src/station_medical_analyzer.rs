//! Private, read-only diagnostics from a held medical analyzer.

use crucible_damage::{DamageCatalog, Damageable};
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, InteractionKind, InteractionRequest, active_hand_item,
    check_actor_action, check_reach,
};
use crucible_items::Item;
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_players::{ConnectionId, NetUserId, PlayerControlled, Players, SessionStatus};
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, InputControl, NeutralValue as N,
    send_network_event,
};
use crucible_vitals::{VitalState, Vitals};

const RANGE: f32 = 1.5;
type ClinicalStatus = fn(&World, EntityUid) -> Option<&'static str>;

struct MedicalAnalyzer;
impl Component for MedicalAnalyzer {}

fn operator(
    world: &World,
    actor: EntityUid,
    connection: ConnectionId,
    control: InputControl,
) -> Option<NetUserId> {
    let phase = world.resource::<CurrentRoundPhase>()?;
    if control.entity != actor || phase.phase != RoundPhase::InRound || phase.round != control.round
    {
        return None;
    }
    let user = &world.get::<PlayerControlled>(actor)?.user;
    let session = world.resource::<Players>()?.session(user)?;
    (session.status() == SessionStatus::InGame
        && session.entity() == Some(actor)
        && session.connection() == connection
        && session.control_generation() == control.generation)
        .then(|| user.clone())
}

fn report(
    world: &mut World,
    actor: EntityUid,
    input: &InputCommandReceived,
    clinical_status: ClinicalStatus,
) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let (connection, control) = input.origin?;
    let user = operator(world, actor, connection, control)?;
    let patient_net = input.target?;
    let patient = world.entity_by_net(patient_net)?;
    let analyzer = active_hand_item(world, actor).ok()??;
    if !world.has::<MedicalAnalyzer>(analyzer) || !world.has::<Vitals>(patient) {
        return None;
    }
    let item = world.get::<Item>(analyzer)?;
    let custody = (item.identity(), item.location_revision());
    let request = InteractionRequest {
        actor,
        target: patient,
        kind: InteractionKind::Using { used: analyzer },
        range: RANGE,
    };
    check_reach(world, request).ok()?;
    check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).ok()?;
    if operator(world, actor, connection, control).as_ref() != Some(&user)
        || active_hand_item(world, actor) != Ok(Some(analyzer))
        || !world.has::<MedicalAnalyzer>(analyzer)
    {
        return None;
    }
    let item = world.get::<Item>(analyzer)?;
    if (item.identity(), item.location_revision()) != custody {
        return None;
    }
    check_reach(world, request).ok()?;
    let vitals = world.get::<Vitals>(patient)?;
    let state = match vitals.state() {
        VitalState::Alive => "alive",
        VitalState::Critical => "critical",
        VitalState::Dead => "dead",
    };
    let damage = world.get::<Damageable>(patient)?;
    let types = damage
        .damage()
        .iter()
        .map(|(id, amount)| (id.to_owned().into(), N::Int(i64::from(amount.raw()))))
        .collect();
    let groups = world
        .resource::<DamageCatalog>()?
        .group_totals(damage)
        .map(|(id, amount)| (id.to_owned().into(), N::Int(i64::from(amount.raw()))))
        .collect();
    let total = i64::from(damage.total().raw());
    let mut fields = vec![
        ("patient".into(), N::Entity(patient_net)),
        ("lifeState".into(), N::str(state)),
        ("unitsPerPoint".into(), N::UInt(100)),
        ("total".into(), N::Int(total)),
        ("damageTypes".into(), N::Struct(types)),
        ("damageGroups".into(), N::Struct(groups)),
    ];
    if let Some(status) = clinical_status(world, patient) {
        fields.push(("zombieCondition".into(), N::str(status)));
    }
    send_network_event(
        world,
        EventTarget::Player(user),
        "station-medical-analyzer-report",
        N::Struct(fields),
    );
    Some(())
}

struct MedicalAnalyzerSystem(ClinicalStatus);
impl System for MedicalAnalyzerSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        let clinical_status = self.0;
        init.subscribe::<Hands, InputCommandReceived, _>(move |world, actor, input| {
            let _ = report(world, actor, input, clinical_status);
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>, clinical_status: ClinicalStatus) {
    ctx.component(
        ComponentSpec::<MedicalAnalyzer>::new("StationMedicalAnalyzer")
            .from_prototype(|_| Ok(MedicalAnalyzer)),
    )
    .system(MedicalAnalyzerSystem(clinical_status));
}
