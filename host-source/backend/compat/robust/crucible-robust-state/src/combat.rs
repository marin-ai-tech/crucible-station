//! Snapshots of the Combat arena in the pinned SS14 schema.

use crucible_ecs::Tick;
use crucible_replication::NeutralValue as N;

use crate::client_value::ClientValue as V;
use crate::lobby::game_time;
use crate::status::net;

pub(crate) const MODE_COMPONENT: &str = "StationCombatMode";
pub(crate) const MELEE_COMPONENT: &str = "StationMeleeReaction";
pub(crate) const GUN_COMPONENT: &str = "StationGunReaction";
pub(crate) const BLOCK_COMPONENT: &str = "StationShieldAction";
pub(crate) const MAGAZINE_COMPONENT: &str = "CombatAmmoSupply";
pub(crate) const CARTRIDGE_COMPONENT: &str = "StationCartridge";
pub(crate) const PROJECTILE_COMPONENT: &str = "CombatProjectile";
pub(crate) const ACTION_COMPONENT: &str = "StationCombatAction";
pub(crate) const IMPACT_EVENT: &str = "station-combat-impact";

pub(crate) const MODE: &str =
    "Content.Shared.CombatMode.CombatModeComponent+CombatModeComponent_AutoState";
pub(crate) const MELEE: &str =
    "Content.Shared.Weapons.Melee.MeleeWeaponComponent+MeleeWeaponComponent_AutoState";
pub(crate) const MELEE_DELTA: &str =
    "Content.Shared.Weapons.Melee.MeleeWeaponComponent+MeleeWeaponComponent_AutoDeltaState";
pub(crate) const GUN: &str =
    "Content.Shared.Weapons.Ranged.Components.GunComponent+GunComponent_AutoState";
pub(crate) const GUN_DELTA: &str =
    "Content.Shared.Weapons.Ranged.Components.GunComponent+GunComponent_AutoDeltaState";
pub(crate) const BLOCK: &str =
    "Content.Shared.Blocking.Components.BlockingComponent+BlockingComponent_AutoState";
pub(crate) const BLOCK_DELTA: &str =
    "Content.Shared.Blocking.Components.BlockingComponent+BlockingComponent_AutoDeltaState";
pub(crate) const MAGAZINE: &str = "Content.Shared.Weapons.Ranged.Components.BallisticAmmoProviderComponent+BallisticAmmoProviderComponent_AutoState";
pub(crate) const MAGAZINE_DELTA: &str = "Content.Shared.Weapons.Ranged.Components.BallisticAmmoProviderComponent+BallisticAmmoProviderComponent_AutoDeltaState";
pub(crate) const CHAMBER: &str = "Content.Shared.Weapons.Ranged.Components.ChamberMagazineAmmoProviderComponent+ChamberMagazineAmmoProviderComponent_AutoState";
pub(crate) const CARTRIDGE: &str = "Content.Shared.Weapons.Ranged.Components.CartridgeAmmoComponent+CartridgeAmmoComponent_AutoState";
pub(crate) const PROJECTILE: &str =
    "Content.Shared.Projectiles.ProjectileComponent+ProjectileComponent_AutoState";
pub(crate) const IMPACT: &str = "Content.Shared.Projectiles.ImpactEffectEvent";

fn entity(snapshot: &N, field: &str) -> V {
    snapshot.field(field).and_then(net).unwrap_or(V::Null)
}

fn flag(snapshot: &N, field: &str) -> V {
    V::Bool(snapshot.field(field) == Some(&N::Bool(true)))
}

pub(crate) const ACTION_MASK: u64 = (1 << 2) | (1 << 6) | (1 << 15);

pub(crate) fn action_fields(snapshot: &N) -> [(&'static str, V); 3] {
    [
        ("EntIcon", entity(snapshot, "icon")),
        ("Toggled", flag(snapshot, "toggled")),
        ("ItemIconStyle", V::UInt(0)), // BigItem on the pinned schema.
    ]
}

fn count(snapshot: &N, field: &str) -> u32 {
    match snapshot.field(field) {
        Some(N::UInt(value)) => *value as u32,
        _ => 0,
    }
}

fn ready(snapshot: &N, tick_rate: u32) -> V {
    V::Int(game_time(Tick(count(snapshot, "ready")), tick_rate))
}

pub(crate) fn mode(snapshot: &N) -> V {
    V::typed(
        MODE,
        V::Struct(vec![
            ("CombatToggleActionEntity", entity(snapshot, "action")),
            ("IsInCombatMode", flag(snapshot, "enabled")),
            ("ToggleMouseRotator", V::Bool(true)),
        ]),
    )
}

fn combat_audio_params() -> V {
    V::Struct(vec![
        ("MaxDistance", V::F32(15.0)),
        ("ReferenceDistance", V::F32(1.0)),
        ("RolloffFactor", V::F32(1.0)),
        ("_pitch", V::F32(1.0)),
    ])
}

/// Presentation of a strike from the client prototype, which the server does not model: (`Animation`,
/// `WideAnimationRotation` in degrees). `Stunbaton`: `animation: WeaponArcThrust`,
/// `wideAnimationRotation: -135`. Other weapons are like `Wrench` (`wideAnimationRotation: 135`,
/// `Animation` is not set).
fn presentation(prototype: Option<&str>) -> (Option<&'static str>, f64) {
    match prototype {
        Some("Stunbaton") => (Some("WeaponArcThrust"), -135.0),
        _ => (None, 135.0),
    }
}

/// Strike damage from the snapshot: damage type → hundredths.
fn damage(snapshot: &N) -> V {
    let entries = match snapshot.field("damage") {
        Some(N::Struct(amounts)) => amounts
            .iter()
            .filter_map(|(id, amount)| match amount {
                N::Int(raw) => Some((V::Str(id.to_string()), V::Int(*raw))),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    V::typed(
        "Content.Shared.Damage.DamageSpecifier",
        V::Struct(vec![("DamageDict", V::Map(entries))]),
    )
}

/// `MeleeWeapon` of a weapon. Range, arc, rate and damage come from the strike profile that the
/// server applies (the `StationMeleeReaction` snapshot): every weapon has its own. The `AttackRate` is strikes per
/// second, tick rate / profile interval.
pub(crate) fn melee(snapshot: &N, full: bool, tick_rate: u32, prototype: Option<&str>) -> V {
    let mut fields = vec![
        ("NextAttack", ready(snapshot, tick_rate)),
        ("Attacking", flag(snapshot, "attacking")),
        ("SwingLeft", flag(snapshot, "swing_left")),
    ];
    if !full {
        return V::typed(
            MELEE_DELTA,
            V::Delta((1 << 2) | (1 << 5) | (1 << 16), fields),
        );
    }
    if let Some(N::F64(arc)) = snapshot.field("arc") {
        fields.push(("Angle", V::F64(*arc)));
    }
    if let Some(N::UInt(interval)) = snapshot.field("interval")
        && *interval > 0
    {
        fields.push(("AttackRate", V::F32(tick_rate as f32 / *interval as f32)));
    }
    if let Some(N::F32(range)) = snapshot.field("range") {
        fields.push(("Range", V::F32(*range)));
    }
    let (animation, wide_rotation) = presentation(prototype);
    if let Some(animation) = animation {
        fields.push(("Animation", V::Str(animation.into())));
    }
    fields.extend([
        ("ClickDamageModifier", V::Int(100)),
        ("Damage", damage(snapshot)),
        // The baton has no `soundHit` in its prototype, and the client default is not
        // derived from the data; an empty HitSound crashes the client's `PlayHitSound` (combat-reference.md), so
        // all weapons use the attributed collection `MetalThud`.
        (
            "HitSound",
            V::typed(
                "Robust.Shared.Audio.SoundCollectionSpecifier",
                V::Struct(vec![
                    ("Params", combat_audio_params()),
                    (
                        "Collection",
                        V::Struct(vec![("Id", V::Str("MetalThud".into()))]),
                    ),
                ]),
            ),
        ),
        ("MustBeEquippedToUse", V::Bool(false)),
        ("WideAnimation", V::Str("WeaponArcSlash".into())),
        ("WideAnimationRotation", V::F64(wide_rotation.to_radians())),
    ]);
    V::typed(MELEE, V::Struct(fields))
}

pub(crate) fn gun(snapshot: &N, full: bool, tick_rate: u32) -> V {
    let mut fields = vec![
        ("ShotCounter", V::Int(count(snapshot, "shots").into())),
        ("NextFire", ready(snapshot, tick_rate)),
    ];
    if !full {
        return V::typed(GUN_DELTA, V::Delta((1 << 17) | (1 << 21), fields));
    }
    fields.extend([
        ("AvailableModes", V::UInt(1)),
        ("SelectedMode", V::UInt(1)),
        ("FireRate", V::F32(5.0)),
        ("FireRateModified", V::F32(5.0)),
        ("CameraRecoilScalar", V::F32(1.0)),
        ("CameraRecoilScalarModified", V::F32(1.0)),
        ("ProjectileSpeedModified", V::F32(40.0)),
        (
            "SoundGunshotModified",
            V::typed(
                "Robust.Shared.Audio.SoundPathSpecifier",
                V::Struct(vec![
                    (
                        "Path",
                        V::Str("/Audio/Weapons/Guns/Gunshots/mk58.ogg".into()),
                    ),
                    ("Params", combat_audio_params()),
                ]),
            ),
        ),
        ("UseKey", V::Bool(true)),
    ]);
    V::typed(GUN, V::Struct(fields))
}

pub(crate) fn block(snapshot: &N, full: bool) -> V {
    let fields = vec![
        ("User", entity(snapshot, "owner")),
        ("IsRaised", flag(snapshot, "raised")),
        ("BlockingToggleActionEntity", entity(snapshot, "action")),
    ];
    if full {
        V::typed(BLOCK, V::Struct(fields))
    } else {
        V::typed(BLOCK_DELTA, V::Delta(0b111, fields))
    }
}

pub(crate) fn magazine(snapshot: &N, full: bool) -> V {
    let mut fields = vec![(
        "UnspawnedCount",
        V::Int(match snapshot {
            N::UInt(rounds) => *rounds as i64,
            _ => 0,
        }),
    )];
    if !full {
        return V::typed(MAGAZINE_DELTA, V::Delta(1, fields));
    }
    fields.extend([
        ("Cycleable", V::Bool(true)),
        ("Entities", V::List(Vec::new())),
    ]);
    V::typed(MAGAZINE, V::Struct(fields))
}

pub(crate) fn chamber() -> V {
    V::typed(
        CHAMBER,
        V::Struct(vec![
            ("AutoCycle", V::Bool(true)),
            ("BoltClosed", V::Bool(true)),
            ("CanRack", V::Bool(true)),
        ]),
    )
}

pub(crate) fn cartridge(snapshot: &N) -> V {
    V::typed(
        CARTRIDGE,
        V::Struct(vec![
            ("MarkSpentAsTrash", V::Bool(true)),
            ("Spent", V::Bool(snapshot == &N::Bool(true))),
        ]),
    )
}

pub(crate) fn projectile(snapshot: &N) -> V {
    V::typed(
        PROJECTILE,
        V::Struct(vec![
            (
                "Angle",
                V::F64(match snapshot.field("angle") {
                    Some(N::F64(angle)) => *angle,
                    _ => 0.0,
                }),
            ),
            ("Shooter", entity(snapshot, "shooter")),
            ("Weapon", entity(snapshot, "weapon")),
            ("DelayToAcknowledgeShooter", V::Int(10_000_000)),
        ]),
    )
}

pub(crate) fn container_entries(snapshot: &N) -> impl Iterator<Item = (V, V)> + '_ {
    ["gun_chamber", "gun_magazine"].into_iter().map(|slot| {
        (
            V::Str(slot.to_owned()),
            V::Struct(vec![
                ("ContainerType", V::Str("ContainerSlot".into())),
                (
                    "ContainedEntities",
                    V::List(snapshot.field(slot).and_then(net).into_iter().collect()),
                ),
                ("OccludesLight", V::Bool(true)),
            ]),
        )
    })
}

pub(crate) fn impact(snapshot: &N) -> Option<V> {
    let N::Vec2(position) = snapshot.field("position")? else {
        return None;
    };
    Some(V::Struct(vec![
        ("Prototype", V::Str("BulletImpactEffect".into())),
        (
            "Coordinates",
            V::Struct(vec![
                ("NetEntity", snapshot.field("frame").and_then(net)?),
                ("Position", V::Vec2(*position)),
            ]),
        ),
    ]))
}

#[cfg(test)]
mod tests {
    use crucible_schema::{Codec, Schema, WireValue};

    use super::*;
    use crate::client_value::ValueBuilder;

    /// A `StationMeleeReaction` snapshot with a strike profile, as the Station server provides it.
    fn weapon_snapshot(interval: u64, blunt: i64) -> N {
        N::Struct(vec![
            ("attacking".into(), N::Bool(true)),
            ("range".into(), N::F32(1.5)),
            ("arc".into(), N::F64(60_f64.to_radians())),
            ("interval".into(), N::UInt(interval)),
            (
                "damage".into(),
                N::Struct(vec![("Blunt".into(), N::Int(blunt))]),
            ),
        ])
    }

    fn full_fields(builder: &ValueBuilder<'_>, codec: &Codec<'_>, state: &V) -> Vec<WireValue> {
        let full = builder.object(MELEE, state).unwrap();
        let bytes = codec.encode_root(&full).unwrap();
        let decoded = codec.decode_root(&bytes).unwrap();
        let WireValue::Tagged(386, body) = decoded else {
            panic!("expected the full melee state: {decoded:?}");
        };
        let WireValue::Fields(fields) = *body else {
            panic!("expected fields in the full melee state");
        };
        fields
    }

    fn f32_field(value: &WireValue) -> f32 {
        let WireValue::Bytes(bytes) = value else {
            panic!("expected f32: {value:?}");
        };
        f32::from_le_bytes(bytes.as_slice().try_into().unwrap())
    }

    fn f64_field(value: &WireValue) -> f64 {
        match value {
            WireValue::Bytes(bytes) => f64::from_le_bytes(bytes.as_slice().try_into().unwrap()),
            WireValue::Fields(fields) => f64_field(&fields[0]),
            other => panic!("expected f64: {other:?}"),
        }
    }

    #[test]
    fn wrench_hit_sound_preserves_melee_delta() {
        let schema = Schema::client().unwrap();
        let builder = ValueBuilder::new(schema);
        let codec = Codec::new(schema);
        let snapshot = weapon_snapshot(20, 450);

        let fields = full_fields(
            &builder,
            &codec,
            &melee(&snapshot, true, 30, Some("Wrench")),
        );

        // SoundCollectionSpecifier (237), AudioParams, then the present Collection ProtoId.
        let mut sound = vec![0xed, 0x01, 0];
        for value in [15.0_f32, 0.0, 1.0, 1.0] {
            sound.extend_from_slice(&value.to_le_bytes());
        }
        sound.push(0); // No pitch variation.
        sound.extend_from_slice(&1.0_f32.to_le_bytes());
        sound.extend_from_slice(&0.0_f32.to_le_bytes());
        sound.extend_from_slice(&[1, 21, 1, 10, 9]);
        sound.extend_from_slice(b"MetalThud");
        assert_eq!(codec.encode_root(&fields[11]).unwrap(), sound);
        assert_eq!(fields[14], WireValue::Null); // NoDamageSound
        assert_eq!(fields[20], WireValue::Null); // SwingSound

        let delta = builder
            .object(MELEE_DELTA, &melee(&snapshot, false, 30, Some("Wrench")))
            .unwrap();
        // Type 387, mask 0x10024, NextAttack=0, Attacking=true, SwingLeft=false.
        assert_eq!(
            codec.encode_root(&delta).unwrap(),
            [0x83, 0x03, 0xa4, 0x80, 0x04, 0, 1, 0],
        );
    }

    /// The full state of the wrench from its profile (`StationWrenchLight`: 1.5 m, 60°, 20 ticks, Blunt
    /// 4.5) matches the previous one byte for byte, where these numbers were constants.
    #[test]
    fn wrench_full_state_is_unchanged_by_profile_data() {
        let schema = Schema::client().unwrap();
        let builder = ValueBuilder::new(schema);
        let codec = Codec::new(schema);
        let snapshot = weapon_snapshot(20, 450);
        let previous = V::typed(
            MELEE,
            V::Struct(vec![
                ("NextAttack", ready(&snapshot, 30)),
                ("Attacking", V::Bool(true)),
                ("SwingLeft", V::Bool(false)),
                ("Angle", V::F64(60_f64.to_radians())),
                ("AttackRate", V::F32(1.5)),
                ("ClickDamageModifier", V::Int(100)),
                (
                    "Damage",
                    V::typed(
                        "Content.Shared.Damage.DamageSpecifier",
                        V::Struct(vec![(
                            "DamageDict",
                            V::Map(vec![(V::Str("Blunt".into()), V::Int(450))]),
                        )]),
                    ),
                ),
                (
                    "HitSound",
                    V::typed(
                        "Robust.Shared.Audio.SoundCollectionSpecifier",
                        V::Struct(vec![
                            ("Params", combat_audio_params()),
                            (
                                "Collection",
                                V::Struct(vec![("Id", V::Str("MetalThud".into()))]),
                            ),
                        ]),
                    ),
                ),
                ("MustBeEquippedToUse", V::Bool(false)),
                ("Range", V::F32(1.5)),
                ("WideAnimation", V::Str("WeaponArcSlash".into())),
                ("WideAnimationRotation", V::F64(135_f64.to_radians())),
            ]),
        );
        let encode = |state: &V| {
            codec
                .encode_root(&builder.object(MELEE, state).unwrap())
                .unwrap()
        };
        assert_eq!(
            encode(&melee(&snapshot, true, 30, Some("Wrench"))),
            encode(&previous)
        );
    }

    /// StationExpanded acceptance, wave 2: the `Stunbaton` baton gets its own numbers
    /// (`StationStunbatonLight`: 23 ticks at 30 Hz, 1.30 strikes per second, Blunt 7) and the presentation of the
    /// client prototype (`WeaponArcThrust`, rotation −135°), not the wrench's constants.
    #[test]
    fn stunbaton_full_state_carries_its_own_profile() {
        let schema = Schema::client().unwrap();
        let builder = ValueBuilder::new(schema);
        let codec = Codec::new(schema);
        let baton = full_fields(
            &builder,
            &codec,
            &melee(&weapon_snapshot(23, 700), true, 30, Some("Stunbaton")),
        );
        let wrench = full_fields(
            &builder,
            &codec,
            &melee(&weapon_snapshot(20, 450), true, 30, Some("Wrench")),
        );
        // Fields by schema: 1 Angle, 2 Animation, 4 AttackRate, 9 Damage, 15 Range,
        // 22 WideAnimationRotation.
        let rate = f32_field(&baton[4]);
        assert!((rate - 1.3).abs() < 0.01, "AttackRate {rate}");
        assert_eq!(rate, 30.0 / 23.0);
        assert_eq!(f32_field(&wrench[4]), 1.5);
        assert_eq!(f32_field(&baton[15]), 1.5);
        assert_eq!(f64_field(&baton[1]), 60_f64.to_radians());
        let blunt = |amount: i64| {
            let damage = V::Struct(vec![(
                "DamageDict",
                V::Map(vec![(V::Str("Blunt".into()), V::Int(amount))]),
            )]);
            codec
                .encode_root(
                    &builder
                        .object("Content.Shared.Damage.DamageSpecifier", &damage)
                        .unwrap(),
                )
                .unwrap()
        };
        assert_eq!(codec.encode_root(&baton[9]).unwrap(), blunt(700));
        assert_eq!(codec.encode_root(&wrench[9]).unwrap(), blunt(450));
        assert_eq!(f64_field(&baton[22]), (-135_f64).to_radians());
        assert_eq!(f64_field(&wrench[22]), 135_f64.to_radians());
        let thrust = b"WeaponArcThrust";
        let encoded = |prototype| {
            let state = melee(&weapon_snapshot(23, 700), true, 30, Some(prototype));
            codec
                .encode_root(&builder.object(MELEE, &state).unwrap())
                .unwrap()
        };
        let carries_thrust =
            |bytes: Vec<u8>| bytes.windows(thrust.len()).any(|window| window == thrust);
        assert!(carries_thrust(encoded("Stunbaton")));
        assert!(!carries_thrust(encoded("Wrench")));
        assert_ne!(baton[2], wrench[2]);
    }
}
