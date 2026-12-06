//! Captured components that contribute to the same Robust state.

use std::collections::HashMap;
use std::sync::Arc;

use crucible_ecs::{NetEntity, Tick};
use crucible_environment::ENVIRONMENT_EXPOSURE_COMPONENT;
use crucible_replication::{EntityState, NeutralValue as N, PlayerStateFrame};
use crucible_status::{ACTIONS_COMPONENT, ACTIVE_STATUSES_COMPONENT};
use crucible_vitals::VITALS_COMPONENT;

use crate::client_value::{BuildError, ClientValue as V};
use crate::hands::CONTAINER_STATE;
use crate::status;
use crate::vitals::{ALERT_STATE, ClientVitals};

#[derive(Debug, Default)]
pub(crate) struct Projections(HashMap<NetEntity, EntityProjection>);

#[derive(Debug, Default)]
struct EntityProjection {
    hands: Source,
    inventory: Source,
    storage: Source,
    actions: Source,
    statuses: Source,
    vitals: Source,
    damage: Source,
    needs: Source,
    exposure: Source,
    gun: Source,
    /// A detention the client already knows about (`Cuffable`): a body in handcuffs.
    cuffed: bool,
}

#[derive(Debug, Default)]
struct Source {
    value: Option<Arc<N>>,
    // Retain the removal tick for subsequent frames until the component returns or PVS resets.
    removed: Option<Tick>,
}

impl Source {
    fn accept(&mut self, entity: &EntityState, name: &str) -> Option<Tick> {
        if let Some(state) = entity.component(name) {
            self.value = Some(Arc::clone(&state.value));
            self.removed = None;
            return Some(state.last_modified);
        }
        if entity.full
            || entity
                .component_set
                .as_ref()
                .is_some_and(|set| !set.iter().any(|present| present.as_ref() == name))
        {
            if self.value.take().is_some() {
                self.removed = Some(entity.last_modified);
            }
            return self.removed;
        }
        None
    }

    fn value(&self) -> Option<&N> {
        self.value.as_deref()
    }
}

#[derive(Default)]
pub(crate) struct MergedStates {
    pub(crate) containers: Option<(Tick, V)>,
    pub(crate) actions: Option<(Tick, V)>,
    pub(crate) alerts: Option<(Tick, V)>,
    /// `Cuffable` of a body: on a change of detention and in the full state of a detained one, for all viewers.
    pub(crate) cuffable: Option<(Tick, V)>,
}

impl Projections {
    pub(crate) fn begin_frame(&mut self, frame: &PlayerStateFrame) {
        for entity in frame.deletions.iter().chain(&frame.left_view) {
            self.0.remove(entity);
        }
        if frame.is_full() {
            self.0.retain(|net, _| frame.entity(*net).is_some());
        }
    }

    pub(crate) fn accept(
        &mut self,
        entity: &EntityState,
        owner: bool,
        tick_rate: u32,
    ) -> Result<MergedStates, BuildError> {
        if !self.0.contains_key(&entity.entity)
            && !entity.components.iter().any(|component| {
                matches!(
                    component.name.as_ref(),
                    "Hands"
                        | "Inventory"
                        | "StorageContainer"
                        | ACTIONS_COMPONENT
                        | ACTIVE_STATUSES_COMPONENT
                        | crate::combat::GUN_COMPONENT
                ) || owner
                    && matches!(
                        component.name.as_ref(),
                        VITALS_COMPONENT
                            | "Damageable"
                            | crucible_substances::METABOLISM_COMPONENT
                            | ENVIRONMENT_EXPOSURE_COMPONENT
                    )
            })
        {
            return Ok(MergedStates::default());
        }
        let projection = self.0.entry(entity.entity).or_default();
        let hands = projection.hands.accept(entity, "Hands");
        let inventory = projection.inventory.accept(entity, "Inventory");
        let storage = projection.storage.accept(entity, "StorageContainer");
        let actions = projection.actions.accept(entity, ACTIONS_COMPONENT);
        let statuses = projection
            .statuses
            .accept(entity, ACTIVE_STATUSES_COMPONENT);
        let gun = projection.gun.accept(entity, crate::combat::GUN_COMPONENT);
        let containers = [hands, inventory, storage, actions, statuses, gun]
            .into_iter()
            .flatten()
            .max()
            .map(|tick| (tick, projection.containers()));
        let actions = actions.map(|tick| (tick, status::actions_state(projection.actions.value())));
        let cuffable = statuses.and_then(|tick| {
            let cuffed = status::detained(projection.statuses.value());
            let announce = cuffed != projection.cuffed || (cuffed && entity.full);
            projection.cuffed = cuffed;
            announce.then(|| (tick, status::cuffable_state(cuffed)))
        });
        let alerts = if owner {
            let vitals = projection.vitals.accept(entity, VITALS_COMPONENT);
            let damage = projection.damage.accept(entity, "Damageable");
            let needs = projection
                .needs
                .accept(entity, crucible_substances::METABOLISM_COMPONENT);
            let exposure = projection
                .exposure
                .accept(entity, ENVIRONMENT_EXPOSURE_COMPONENT);
            match [vitals, damage, statuses, needs, exposure]
                .into_iter()
                .flatten()
                .max()
            {
                Some(tick) => Some((tick, projection.alerts(tick_rate)?)),
                None => None,
            }
        } else {
            projection.vitals = Source::default();
            projection.damage = Source::default();
            projection.needs = Source::default();
            projection.exposure = Source::default();
            None
        };
        Ok(MergedStates {
            containers,
            actions,
            alerts,
            cuffable,
        })
    }
}

impl EntityProjection {
    fn containers(&self) -> V {
        let mut entries = Vec::new();
        let slots = self.inventory.value().or_else(|| {
            self.inventory.removed.is_none().then_some(())?;
            self.hands.value()?.field("containers")
        });
        if let Some(slots) = slots {
            entries.extend(crate::hands::container_entries(slots));
        }
        if let Some(storage) = self.storage.value() {
            entries.push(crate::storage::container_entry(storage));
        }
        if let Some(actions) = self.actions.value() {
            entries.push(status::container_entry("actions", Some(actions), false));
        }
        if let Some(statuses) = self.statuses.value() {
            entries.push(status::container_entry(
                "status-effects",
                statuses.field("entities"),
                true,
            ));
        }
        if let Some(gun) = self
            .gun
            .value()
            .filter(|_| self.inventory.removed.is_none())
        {
            for (slot, fallback) in crate::combat::container_entries(gun) {
                // A named inventory slot supplies the contents, including when it is empty.
                match entries.iter_mut().find(|(key, _)| *key == slot) {
                    Some((_, V::Struct(fields))) => fields.push(("OccludesLight", V::Bool(true))),
                    Some(_) => {}
                    None => entries.push((slot, fallback)),
                }
            }
        }
        V::typed(
            CONTAINER_STATE,
            V::Struct(vec![("Containers", V::Map(entries))]),
        )
    }

    fn alerts(&self, tick_rate: u32) -> Result<V, BuildError> {
        let mut entries = Vec::new();
        if let (Some(vitals), Some(N::Int(total))) = (
            self.vitals.value(),
            self.damage.value().and_then(|damage| damage.field("total")),
        ) {
            entries.push(ClientVitals::from_snapshot(vitals)?.alert_entry(*total));
        }
        if let Some(statuses) = self.statuses.value() {
            entries.extend(status::stun_alert(statuses, tick_rate));
            entries.extend(status::detained_alert(statuses));
        }
        if let Some(needs) = self.needs.value() {
            entries.extend(crate::substances::thirst_alert(needs));
        }
        if let Some(exposure) = self.exposure.value() {
            entries.extend(crate::environment::alert_entries(exposure));
        }
        Ok(V::typed(
            ALERT_STATE,
            V::Struct(vec![("Alerts", V::Map(entries))]),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crucible_replication::ComponentState;

    fn net(raw: u32) -> NetEntity {
        NetEntity::from_raw(raw)
    }

    fn component(name: &str, tick: u32, value: N) -> ComponentState {
        ComponentState {
            name: Arc::from(name),
            last_modified: Tick(tick),
            fields: None,
            value: Arc::new(value),
        }
    }

    fn entity(tick: u32, full: bool, components: Vec<ComponentState>) -> EntityState {
        EntityState {
            entity: net(1),
            last_modified: Tick(tick),
            full,
            prototype: None,
            components,
            component_set: None,
        }
    }

    fn hands(tick: u32, item: u32) -> ComponentState {
        component(
            "Hands",
            tick,
            N::Struct(vec![(
                "containers".into(),
                N::List(vec![N::Struct(vec![
                    ("name".into(), N::str("right")),
                    ("item".into(), N::Entity(net(item))),
                ])]),
            )]),
        )
    }

    fn statuses(tick: u32, start: u32, end: u32) -> ComponentState {
        component(
            ACTIVE_STATUSES_COMPONENT,
            tick,
            N::Struct(vec![
                ("entities".into(), N::List(vec![N::Entity(net(3))])),
                (
                    "stun".into(),
                    N::Struct(vec![
                        ("start".into(), N::UInt(start.into())),
                        ("end".into(), N::UInt(end.into())),
                    ]),
                ),
            ]),
        )
    }

    fn dictionary(value: &V) -> &[(V, V)] {
        let V::Typed(_, value) = value else {
            panic!("expected type");
        };
        let V::Struct(fields) = value.as_ref() else {
            panic!("expected state");
        };
        let [(_, V::Map(entries))] = fields.as_slice() else {
            panic!("expected dictionary");
        };
        entries
    }

    fn contained<'a>(value: &'a V, key: &str) -> Option<&'a V> {
        dictionary(value)
            .iter()
            .find_map(|(name, value)| match (name, value) {
                (V::Str(name), V::Struct(fields)) if name == key => fields
                    .iter()
                    .find_map(|(key, value)| (*key == "ContainedEntities").then_some(value)),
                _ => None,
            })
    }

    #[test]
    fn queued_snapshots_keep_the_hand_and_stun_from_each_tick() {
        let earlier = entity(15, true, vec![hands(14, 10), statuses(15, 15, 255)]);
        let later = entity(58, false, vec![hands(55, 11), statuses(58, 58, 495)]);
        let newest_in_memory = later.clone();
        let mut projected = Projections::default();
        let old = projected.accept(&earlier, true, 30).unwrap();
        let new = projected.accept(&newest_in_memory, true, 30).unwrap();
        let (tick, containers) = old.containers.unwrap();
        assert_eq!(tick, Tick(15));
        assert_eq!(
            contained(&containers, "right"),
            Some(&V::List(vec![V::Int(10)]))
        );
        let (tick, containers) = new.containers.unwrap();
        assert_eq!(tick, Tick(58));
        assert_eq!(
            contained(&containers, "right"),
            Some(&V::List(vec![V::Int(11)]))
        );
        let (old_tick, old_alerts) = old.alerts.unwrap();
        let (new_tick, new_alerts) = new.alerts.unwrap();
        assert_eq!((old_tick, new_tick), (Tick(15), Tick(58)));
        assert_ne!(dictionary(&old_alerts), dictionary(&new_alerts));
        assert!(
            Projections::default()
                .accept(&earlier, false, 30)
                .unwrap()
                .alerts
                .is_none()
        );
    }

    #[test]
    fn removed_inventory_clears_slots_from_a_retained_gun_snapshot() {
        let mut projected = Projections::default();
        let initial = entity(
            10,
            true,
            vec![
                component(
                    "Inventory",
                    10,
                    N::List(vec![N::Struct(vec![
                        ("name".into(), N::str("gun_magazine")),
                        ("item".into(), N::Null),
                    ])]),
                ),
                component(
                    crate::combat::GUN_COMPONENT,
                    10,
                    N::Struct(vec![
                        ("gun_magazine".into(), N::Entity(net(11))),
                        ("gun_chamber".into(), N::Entity(net(12))),
                    ]),
                ),
            ],
        );
        let (_, before) = projected
            .accept(&initial, false, 30)
            .unwrap()
            .containers
            .unwrap();
        assert_eq!(contained(&before, "gun_magazine"), Some(&V::List(vec![])));
        assert_eq!(
            contained(&before, "gun_chamber"),
            Some(&V::List(vec![V::Int(12)]))
        );

        let mut removed = entity(11, false, Vec::new());
        removed.component_set = Some(vec![Arc::from(crate::combat::GUN_COMPONENT)]);
        let (tick, after) = projected
            .accept(&removed, false, 30)
            .unwrap()
            .containers
            .unwrap();
        assert_eq!(tick, Tick(11));
        assert!(dictionary(&after).is_empty());
    }

    #[test]
    fn structural_removal_resends_empty_actions_and_retains_hand_contents_and_health() {
        let mut projected = Projections::default();
        let initial = entity(
            10,
            true,
            vec![
                hands(9, 10),
                statuses(10, 10, 250),
                component(ACTIONS_COMPONENT, 10, N::List(vec![N::Entity(net(11))])),
                component(
                    VITALS_COMPONENT,
                    9,
                    N::Struct(vec![
                        ("state".into(), N::str("alive")),
                        ("critical_at".into(), N::Int(10000)),
                        ("dead_at".into(), N::Int(20000)),
                    ]),
                ),
                component(
                    "Damageable",
                    9,
                    N::Struct(vec![("total".into(), N::Int(0))]),
                ),
            ],
        );
        let start_alerts = projected
            .accept(&initial, true, 30)
            .unwrap()
            .alerts
            .unwrap()
            .1;
        assert_eq!(dictionary(&start_alerts).len(), 2);
        let mut changed = entity(11, false, Vec::new());
        changed.component_set = Some(vec![
            Arc::from("Hands"),
            Arc::from("Damageable"),
            Arc::from(VITALS_COMPONENT),
        ]);
        for _ in 0..2 {
            let after = projected.accept(&changed, true, 30).unwrap();
            let (tick, containers) = after.containers.unwrap();
            assert_eq!(tick, Tick(11));
            assert_eq!(
                contained(&containers, "right"),
                Some(&V::List(vec![V::Int(10)]))
            );
            assert_eq!(contained(&containers, "status-effects"), None);
            assert_eq!(contained(&containers, "actions"), None);
            assert_eq!(after.actions, Some((Tick(11), status::actions_state(None))));
            let (tick, alerts) = after.alerts.unwrap();
            assert_eq!(tick, Tick(11));
            assert_eq!(dictionary(&alerts), &dictionary(&start_alerts)[..1]);
        }
        projected.begin_frame(&PlayerStateFrame {
            from_tick: Tick(11),
            left_view: vec![initial.entity],
            ..Default::default()
        });
        assert!(
            projected
                .accept(&changed, true, 30)
                .unwrap()
                .containers
                .is_none()
        );
    }

    #[test]
    fn environment_alerts_are_addressed_and_clear_together_with_the_owner_snapshot() {
        fn exposure(tick: u32, hazard: bool) -> ComponentState {
            component(
                ENVIRONMENT_EXPOSURE_COMPONENT,
                tick,
                N::Struct(
                    ["low_pressure", "breathless", "hot"]
                        .into_iter()
                        .map(|field| (field.into(), N::Bool(hazard)))
                        .collect(),
                ),
            )
        }

        let start = entity(
            10,
            true,
            vec![
                statuses(10, 10, 250),
                component(
                    VITALS_COMPONENT,
                    9,
                    N::Struct(vec![
                        ("state".into(), N::str("alive")),
                        ("critical_at".into(), N::Int(10000)),
                        ("dead_at".into(), N::Int(20000)),
                    ]),
                ),
                component(
                    "Damageable",
                    9,
                    N::Struct(vec![("total".into(), N::Int(0))]),
                ),
                exposure(10, true),
            ],
        );
        let mut owner = Projections::default();
        let initial = owner.accept(&start, true, 30).unwrap().alerts.unwrap().1;
        assert_eq!(dictionary(&initial).len(), 5);
        for ((key, entry), (category, alert, severity)) in dictionary(&initial)[2..].iter().zip([
            ("Pressure", "LowPressure", V::Int(1)),
            ("Breathing", "LowOxygen", V::Null),
            ("Temperature", "Hot", V::Int(1)),
        ]) {
            assert_eq!(
                key,
                &V::Struct(vec![
                    ("AlertType", V::Str(alert.to_owned())),
                    ("AlertCategory", V::Str(category.to_owned())),
                ])
            );
            assert_eq!(
                entry,
                &V::Struct(vec![
                    ("Type", V::Str(alert.to_owned())),
                    ("Severity", severity),
                    ("ShowCooldown", V::Bool(true)),
                ])
            );
        }
        let mut witness = Projections::default();
        assert!(witness.accept(&start, false, 30).unwrap().alerts.is_none());
        let clear = entity(14, false, vec![exposure(14, false)]);
        let (tick, state) = owner.accept(&clear, true, 30).unwrap().alerts.unwrap();
        assert_eq!(tick, Tick(14));
        assert_eq!(dictionary(&state), &dictionary(&initial)[..2]);
        assert!(witness.accept(&clear, false, 30).unwrap().alerts.is_none());
    }
}
