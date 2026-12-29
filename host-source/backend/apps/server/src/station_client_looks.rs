//! What the unmodified SS14 client shows for the station's own prototypes.
//!
//! The client knows only its own prototypes. It stops applying a state that names another one, so
//! every entity of an own prototype gets a stock look and its own name before it is first sent.
//! An own prototype without a stock look is sent without a prototype: it is invisible and harmless.
//!
//! The client draws a person from separate body parts. In the shift every new person gets them here,
//! together with the name of the player.

use std::collections::BTreeMap;

use crucible_ecs::{ComponentStartup, EntityUid, System, SystemInit, World};
use crucible_ext::{ENTITY_KIND, Prototypes, RegisterContext};
use crucible_loop::TickPhase;
use crucible_map::Transform;
use crucible_proto::Node;
use crucible_replication::{AuthoritativeStaticPhysics, PresentationName, PrototypeOverride};
use crucible_rounds::chronicle::character_name;

use super::station_body_appearance::{InitialBody, OrganProfile, spawn_organs};
use super::station_grand_shift;

/// Prototype identifiers that the stock client does not have.
const OWN_PREFIXES: [&str; 5] = ["Crucible", "Grand", "PacmanBranch", "Station", "DoorWiring"];

/// Things that stand on the deck. The server decides whether they block the way.
const MACHINES: &[(&str, &str)] = &[
    // Power.
    ("CruciblePowerMonitor", "ComputerPowerMonitoring"),
    ("PacmanBranchAPC", "APCBasic"),
    ("PacmanBranchLamp", "Poweredlight"),
    ("PacmanBranchBackupHVRelay", "SubstationBasic"),
    ("PacmanBranchBackupMV", "CableMV"),
    ("PacmanBranchDockMV", "CableMV"),
    ("PacmanBranchAPCLV", "CableApcExtension"),
    ("PacmanBranchJunctionLV", "CableApcExtension"),
    ("PacmanBranchLampLV", "CableApcExtension"),
    ("CruciblePacmanHvSocket", "CableHV"),
    ("CruciblePlasmaPacman", "PortableGeneratorPacman"),
    ("CruciblePortablePlasmaPacman", "PortableGeneratorPacman"),
    ("CrucibleSolarPanel", "SolarPanel"),
    ("CrucibleTrackedSolarPanel", "SolarPanel"),
    ("CrucibleGrandSolarPanel", "SolarPanel"),
    ("CrucibleSolarTracker", "SolarTracker"),
    ("CrucibleSolarConsole", "ComputerSolarControl"),
    ("CrucibleSolarSmes", "SMESBasic"),
    ("CrucibleGrandSolarLamp", "Poweredlight"),
    ("CrucibleGrandSolarHvStart", "CableHV"),
    ("CrucibleGrandSolarHvLine", "CableHV"),
    ("CrucibleGrandSolarHvEnd", "CableHV"),
    ("CrucibleGrandSolarMvStart", "CableMV"),
    ("CrucibleGrandSolarMvEnd", "CableMV"),
    (
        "CrucibleGrandEngineAccelerator",
        "ParticleAcceleratorControlBox",
    ),
    ("CrucibleGrandEngineEmitter", "Emitter"),
    ("CrucibleGrandEngineChamber", "SingularityGenerator"),
    ("CrucibleGrandEngineField", "ContainmentField"),
    ("CrucibleGrandEngineCollector", "RadiationCollector"),
    ("CrucibleGrandEnginePlasmaFeed", "PlasmaCanister"),
    ("CrucibleGrandEngineCoolantFeed", "NitrogenCanister"),
    ("CrucibleGrandEngineSmes", "SMESBasic"),
    ("CrucibleGrandEngineReserveLamp", "Poweredlight"),
    ("CrucibleBuiltHvCable", "CableHV"),
    ("CrucibleBuiltMvCable", "CableMV"),
    ("CrucibleBuiltSubstation", "SubstationBasic"),
    ("GrandGridBuildLamp", "Poweredlight"),
    // Air.
    ("GrandReturnVent", "GasVentPump"),
    ("GrandGasScrubber", "GasVentScrubber"),
    ("GrandPanicAlarm", "AirAlarm"),
    ("GrandPanicExhaust", "GasVentScrubber"),
    ("GrandGasWaste", "StorageCanister"),
    ("GrandCleanAirReservoir", "AirCanister"),
    ("GrandPortableGasCanister", "StorageCanister"),
    ("GrandFireFixtureDoor", "Firelock"),
    ("GrandWiringEvidenceDoor", "Airlock"),
    ("DoorWiringTestDoor", "Airlock"),
    ("DoorWiringPulseDoor", "Airlock"),
    ("DoorWiringLivePulseDoor", "Airlock"),
    ("CrucibleStationPressureWindow", "Window"),
    ("CrucibleStationPressureWindowFrame", "Grille"),
    // Construction yard.
    ("CrucibleGrandYardWallFrame", "Girder"),
    ("CrucibleGrandYardWindowFrame", "Grille"),
    ("CrucibleGrandYardAirlockFrame", "AirlockAssembly"),
    ("CrucibleGrandYardAirlock", "AirlockEngineering"),
    ("CrucibleGrandYardRapidPad", "Girder"),
    ("CrucibleGrandYardRapidWall", "WallSolid"),
    // Medicine and chemistry.
    ("CrucibleGrandCloningScanner", "MedicalScanner"),
    ("CrucibleGrandCloningConsole", "ComputerCloningConsole"),
    ("CrucibleGrandCloningPod", "CloningPod"),
    ("CrucibleCrewMonitor", "ComputerCrewMonitoring"),
    ("GrandMedicalBaseOutlet", "ChemDispenser"),
    ("GrandMedicalReagentOutlet", "ChemDispenser"),
    ("GrandMedicinePacker", "ChemMaster"),
    ("CrucibleStationHandlingChair", "Chair"),
    // Supply and salvage.
    ("CrucibleGrandDepartmentOrderConsole", "ComputerCargoOrders"),
    ("CrucibleGrandPantryOrderConsole", "ComputerCargoOrders"),
    ("CrucibleGrandCargoApprovalConsole", "ComputerCargoOrders"),
    ("CrucibleGrandCargoDispatchConsole", "ComputerShuttleCargo"),
    ("CrucibleGrandCargoTelepad", "CargoTelepad"),
    ("CrucibleGrandCargoDispatchPallet", "CargoPallet"),
    ("CrucibleGrandCargoFreightHatch", "AirlockExternal"),
    ("CrucibleGrandFreightCrewGangway", "SignalButton"),
    ("CrucibleGrandBountyPrinter", "ComputerCargoBounty"),
    ("CrucibleGrandBountyDispatchConsole", "ComputerShuttleCargo"),
    ("CrucibleGrandInboundMailTeleporter", "CargoMailTeleporter"),
    ("CrucibleGrandSalvageMagnet", "SalvageMagnet"),
    ("CrucibleGrandSalvageVein", "WallRock"),
    ("CrucibleGrandSalvageEgress", "AirlockExternal"),
    ("CrucibleGrandSalvageOreProcessor", "OreProcessor"),
    // Kitchen, garden, bar and cleaning.
    ("CrucibleGrandMicrowave", "KitchenMicrowave"),
    ("CrucibleGrandButcheryHook", "KitchenSpike"),
    ("CrucibleHydroponicTray", "HydroponicsTray"),
    ("CrucibleSeedExtractor", "SeedExtractor"),
    ("CrucibleGrandBarLumenDispenser", "BoozeDispenser"),
    ("CrucibleGrandBarDuskDispenser", "SodaDispenser"),
    ("CrucibleGrandDisposalIntake", "DisposalUnit"),
    ("CrucibleGrandDisposalPipe", "DisposalPipe"),
    ("CrucibleGrandDisposalSwitch", "TwoWayLever"),
    ("CrucibleGrandDisposalReclaim", "DisposalTrunk"),
    ("CrucibleGrandDisposalRecovery", "DisposalTrunk"),
    ("CrucibleJanitorFloorDrain", "FloorDrain"),
    ("CrucibleJanitorLiquidPuddle", "Puddle"),
    // Science.
    (
        "CrucibleGrandResearchTerminal",
        "ComputerResearchAndDevelopment",
    ),
    ("CrucibleGrandResearchFabricator", "Protolathe"),
    ("CrucibleGrandResonancePlate", "MachineArtifactAnalyzer"),
    ("CrucibleGrandResonanceAnalyzer", "ComputerAnalysisConsole"),
    ("CrucibleGrandAnomalyVessel", "MachineAnomalyVessel"),
    ("CrucibleGrandAnomalyEmitter", "MachineAPE"),
    ("CrucibleGrandAnomalyGenerator", "MachineAnomalyGenerator"),
    ("CrucibleGrandPhaseKnot", "AnomalyBluespace"),
    // Security.
    ("CrucibleGrandArmoryGate", "Airlock"),
    ("CrucibleGrandArmoryRack", "GunSafe"),
    ("CrucibleGrandBrigTimer", "SignalSwitch"),
    ("CrucibleGrandTraceAnalyzer", "ComputerCriminalRecords"),
    (
        "CrucibleGrandSecurityRecordsTerminal",
        "ComputerCriminalRecords",
    ),
    ("CrucibleGrandReferenceStand", "Table"),
    // Antagonists.
    ("CrucibleThiefExhibit", "Table"),
    ("CrucibleGrandRevenantOffer", "SignalButton"),
    ("CrucibleGrandRevenantRite", "SignalButton"),
    ("CrucibleGrandDragonOffer", "SignalButton"),
    ("CrucibleGrandDragonRift", "SignalButton"),
    // Evacuation.
    ("CrucibleGrandEvacuationGangway", "SignalButton"),
];

/// Things that people carry or drag.
const ITEMS: &[(&str, &str)] = &[
    ("CruciblePlasmaSheet", "SheetPlasma1"),
    ("CrucibleSmesEnergyCell", "PowerCellMedium"),
    ("CrucibleHvCableCoil", "CableHVStack"),
    ("CrucibleMvCableCoil", "CableMVStack"),
    ("CrucibleStationPressureGlass", "SheetGlass1"),
    ("CrucibleGrandEngineeringBoard", "DoorElectronics"),
    ("CrucibleGrandRapidConstructor", "RCD"),
    ("GrandFireFixtureExtinguisher", "FireExtinguisher"),
    ("GrandWiringEvidenceTool", "Multitool"),
    ("GrandGasWireTool", "Multitool"),
    ("GrandGasLinkTool", "Multitool"),
    ("DoorWiringTestCutter", "Wirecutter"),
    ("DoorWiringTestPulser", "Multitool"),
    ("CrucibleGrandPda", "PassengerPDA"),
    ("CrucibleGrandMessagingCartridge", "NotekeeperCartridge"),
    ("CrucibleMedicalAnalyzer", "HandheldHealthAnalyzer"),
    ("GrandMedicalEvidenceAnalyzer", "HandheldHealthAnalyzer"),
    ("CrucibleBurnDressing", "Ointment"),
    ("CrucibleMedicalGauze", "Gauze"),
    ("CrucibleMedicalBloodBag", "Bloodpack"),
    (
        "CrucibleGrandMedicalUniform",
        "ClothingUniformJumpsuitMedicalDoctor",
    ),
    ("CrucibleGrandBiomassPack", "MaterialBiomass1"),
    ("CrucibleEpinephrineDose", "ChemistryBottleEpinephrine"),
    ("CrucibleFieldDefibrillator", "Defibrillator"),
    ("GrandChemistryVessel", "Beaker"),
    ("GrandMeteredSyringe", "Syringe"),
    ("GrandDyloveneSyringe", "Syringe"),
    ("GrandHyronalinSyringe", "Syringe"),
    ("CrucibleStationTowCrate", "CrateGenericSteel"),
    ("CrucibleGrandEngineeringShipment", "CrateEngineering"),
    ("CrucibleGrandPantryShipment", "CrateGenericSteel"),
    ("CrucibleGrandAmeShipment", "CrateEngineering"),
    ("CrucibleCargoPantryPacket", "BoxCardboard"),
    ("CrucibleGrandBountyManifest", "Paper"),
    ("CrucibleGrandBountyPackingCrate", "CrateGenericSteel"),
    ("CrucibleGrandSealedParcel", "WrappedParcel"),
    ("CrucibleGrandDispatchPacket", "Paper"),
    ("CrucibleGrandSalvageAir", "OxygenTankFilled"),
    ("CrucibleGrandSalvagePick", "Pickaxe"),
    ("CrucibleGrandSalvageOre", "SteelOre1"),
    ("CrucibleGrandSalvageIngot", "IngotGold1"),
    ("CrucibleStationPressureSuit", "ClothingOuterHardsuitEVA"),
    ("CrucibleStationPressureHelmet", "ClothingHeadHelmetEVA"),
    ("CrucibleStationBreathingMask", "ClothingMaskBreath"),
    ("CrucibleStationMagboots", "ClothingShoesBootsMag"),
    ("CrucibleStationBreathingTank", "OxygenTankFilled"),
    ("CrucibleStationBreadSlice", "FoodBreadPlainSlice"),
    ("CrucibleGrandLumenPantryMeal", "FoodBreadPlainSlice"),
    ("CrucibleLumenGrazerCarcass", "FoodMeatHuman"),
    ("CrucibleLumenGrazerPortion", "FoodMeat"),
    ("CrucibleLumenPodSeeds", "WheatSeeds"),
    ("CruciblePrismLumenPodSeeds", "TomatoSeeds"),
    ("CrucibleHydroponicWater", "Bucket"),
    ("CrucibleHydroponicFeed", "Jug"),
    ("CrucibleHydroponicPrismCharge", "Jug"),
    ("CrucibleLumenPod", "FoodTomato"),
    ("CruciblePrismLumenPod", "FoodApple"),
    ("CrucibleGrandBarServingGlass", "DrinkGlass"),
    ("CrucibleJanitorBucket", "Bucket"),
    ("CrucibleJanitorLiquidMop", "MopItem"),
    ("CrucibleGrandDisposalScrap", "FoodPacketChipsTrash"),
    ("CrucibleGrandDisposalTrainingBody", "BodyBag"),
    ("CrucibleCalibrationTile", "FloorTileItemSteel"),
    ("CrucibleGrandPulseProbe", "NodeScanner"),
    ("CrucibleGrandArmoryPistol", "WeaponPistolMk58"),
    ("CrucibleGrandSealedCase", "BriefcaseBrown"),
    ("CrucibleGrandTraceKit", "ForensicScanner"),
    ("CrucibleGrandMindShieldApplicator", "MindShieldImplanter"),
    ("CrucibleGrandRecruitmentFlash", "Flash"),
    ("CrucibleGrandOutbreakAnalyzer", "HandheldHealthAnalyzer"),
    ("CrucibleStationHistoryMedal", "ClothingNeckGoldmedal"),
    // Workwear.
    (
        "CrucibleGrandCaptainUniform",
        "ClothingUniformJumpsuitCaptain",
    ),
    (
        "CrucibleGrandPersonnelUniform",
        "ClothingUniformJumpsuitHoP",
    ),
    (
        "CrucibleGrandChiefEngineerUniform",
        "ClothingUniformJumpsuitChiefEngineer",
    ),
    (
        "CrucibleGrandChiefMedicalUniform",
        "ClothingUniformJumpsuitCMO",
    ),
    (
        "CrucibleGrandResearchUniform",
        "ClothingUniformJumpsuitResearchDirector",
    ),
    (
        "CrucibleGrandQuartermasterUniform",
        "ClothingUniformJumpsuitQM",
    ),
    ("CrucibleGrandCargoUniform", "ClothingUniformJumpsuitCargo"),
    (
        "CrucibleGrandSalvageUniform",
        "ClothingUniformJumpsuitSalvageSpecialist",
    ),
    (
        "CrucibleGrandEngineeringUniform",
        "ClothingUniformJumpsuitEngineering",
    ),
    ("CrucibleGrandAtmosUniform", "ClothingUniformJumpsuitAtmos"),
    (
        "CrucibleGrandAssistantUniform",
        "ClothingUniformJumpsuitColorYellow",
    ),
    (
        "CrucibleGrandDoctorUniform",
        "ClothingUniformJumpsuitMedicalDoctor",
    ),
    (
        "CrucibleGrandChemistUniform",
        "ClothingUniformJumpsuitChemistry",
    ),
    (
        "CrucibleGrandWardenUniform",
        "ClothingUniformJumpsuitWarden",
    ),
    (
        "CrucibleGrandDetectiveUniform",
        "ClothingUniformJumpsuitDetective",
    ),
    ("CrucibleGrandSecurityUniform", "ClothingUniformJumpsuitSec"),
    ("CrucibleGrandChefUniform", "ClothingUniformJumpsuitChef"),
    (
        "CrucibleGrandBartenderUniform",
        "ClothingUniformJumpsuitBartender",
    ),
    (
        "CrucibleGrandBotanistUniform",
        "ClothingUniformJumpsuitHydroponics",
    ),
    (
        "CrucibleGrandJanitorUniform",
        "ClothingUniformJumpsuitJanitor",
    ),
    (
        "CrucibleGrandPassengerUniform",
        "ClothingUniformJumpsuitColorGrey",
    ),
    ("CrucibleGrandDutyShoes", "ClothingShoesColorBlack"),
    ("CrucibleThiefExtractionBeacon", "Multitool"),
    ("CrucibleGrandConsecratedStaff", "Cane"),
    ("CrucibleGrandRiftPike", "Spear"),
];

/// Bodies that a player or the server moves.
const BODIES: &[(&str, &str)] = &[
    ("CrucibleGrandRevenant", "MobRevenant"),
    ("CrucibleGrandSpaceDragon", "MobDragon"),
    ("CrucibleGrandRiftCarp", "MobCarp"),
];

struct Look {
    stock: &'static str,
    fixed: bool,
}

struct Looks(BTreeMap<&'static str, Look>);

/// Entities created since the last tick was sent.
#[derive(Default)]
struct Fresh(Vec<EntityUid>);

fn looks() -> Looks {
    let rows = |rows: &'static [(&str, &str)], fixed| {
        rows.iter()
            .map(move |&(own, stock)| (own, Look { stock, fixed }))
    };
    Looks(
        rows(MACHINES, true)
            .chain(rows(ITEMS, false))
            .chain(rows(BODIES, false))
            .collect(),
    )
}

fn is_own(prototype: &str) -> bool {
    OWN_PREFIXES
        .iter()
        .any(|prefix| prototype.starts_with(prefix))
}

/// A look that a site has chosen itself stays as it is.
fn present(world: &mut World, entity: EntityUid) {
    if world.terminating_or_deleted(entity) {
        return;
    }
    let Some(prototype) = world
        .entity_meta(entity)
        .and_then(|meta| meta.prototype())
        .filter(|prototype| is_own(prototype))
        .map(str::to_owned)
    else {
        return;
    };
    let look = world
        .resource::<Looks>()
        .and_then(|looks| looks.0.get(prototype.as_str()))
        .map(|look| (look.stock, look.fixed));
    let name = world
        .resource::<Prototypes>()
        .and_then(|prototypes| prototypes.set.get(ENTITY_KIND, &prototype))
        .and_then(|prototype| prototype.field("name"))
        .and_then(Node::as_str)
        .map(str::to_owned);
    if !world.has::<PrototypeOverride>(entity) {
        let _ = world.add_component(
            entity,
            PrototypeOverride(look.map(|(stock, _)| stock.into())),
        );
        if look.is_some_and(|(_, fixed)| fixed) && !world.has::<AuthoritativeStaticPhysics>(entity)
        {
            let _ = world.add_component(entity, AuthoritativeStaticPhysics);
        }
    }
    if let Some(name) = name
        && !world.has::<PresentationName>(entity)
    {
        let _ = world.add_component(entity, PresentationName(name.into()));
    }
}

/// Without body parts the client shows only what a person wears and holds.
fn present_person(world: &mut World, body: EntityUid) {
    if world.terminating_or_deleted(body) || !world.has::<InitialBody>(body) {
        return;
    }
    spawn_organs(world, body, &OrganProfile::default());
    let name = character_name(world, body);
    if !name.is_empty() && !world.has::<PresentationName>(body) {
        let _ = world.add_component(body, PresentationName(name.into()));
    }
}

fn present_fresh(world: &mut World, _: f32) {
    let fresh = std::mem::take(&mut world.resource_mut::<Fresh>().expect("the looks queue").0);
    let people = station_grand_shift::enabled(world);
    for entity in fresh {
        present(world, entity);
        if people {
            present_person(world, entity);
        }
    }
}

struct LooksSystem;

impl System for LooksSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Transform, ComponentStartup, _>(|world, entity, _| {
            if let Some(fresh) = world.resource_mut::<Fresh>() {
                fresh.0.push(entity);
            }
        });
    }
}

/// The last phase before the state is sent. A site has given its own look by then.
pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.resource(looks());
    ctx.resource(Fresh::default());
    ctx.system(LooksSystem).tick_phase(
        TickPhase::PostPhysics,
        "station.client_looks",
        present_fresh,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_look_belongs_to_one_own_prototype() {
        assert_eq!(looks().0.len(), MACHINES.len() + ITEMS.len() + BODIES.len());
        assert!(looks().0.keys().all(|own| is_own(own)));
        assert!(looks().0.values().all(|look| !is_own(look.stock)));
    }
}
