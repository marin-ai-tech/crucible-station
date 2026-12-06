//! Read-only structural routes over the existing validated construction catalog.
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use crucible_ecs::World;

use crate::definitions::{Catalog, Graph};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConstructionRouteError {
    ModuleUnavailable,
    UnknownGraph,
    UnknownNode(String),
    SummaryOverflow,
}

impl std::fmt::Display for ConstructionRouteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ModuleUnavailable => f.write_str("crafting module is not available"),
            Self::UnknownGraph => f.write_str("construction graph not found"),
            Self::UnknownNode(node) => write!(f, "construction node not found: {node}"),
            Self::SummaryOverflow => f.write_str("construction route summary overflow"),
        }
    }
}
impl std::error::Error for ConstructionRouteError {}

/// Find a shortest directed route by number of transitions.
/// This checks topology only; it does not authorize or execute construction.
pub fn construction_route(
    world: &World,
    graph: &str,
    from: &str,
    to: &str,
) -> Result<Option<Vec<String>>, ConstructionRouteError> {
    let catalog = world
        .resource::<Arc<Catalog>>()
        .ok_or(ConstructionRouteError::ModuleUnavailable)?;
    let graph = catalog
        .graphs
        .get(graph)
        .ok_or(ConstructionRouteError::UnknownGraph)?;
    route(graph, from, to)
}

/// Catalog snapshot for one transition. It does not imply that the step is currently executable.
#[derive(Clone, Debug, PartialEq)]
pub struct ConstructionStepPreview {
    pub transition: String,
    pub from: String,
    pub to: String,
    pub duration_ticks: u32,
    pub materials: BTreeMap<String, u32>,
    pub tool_quality: Option<String>,
    pub range: f32,
    pub movement_limit: f32,
    pub anchored: Option<bool>,
    pub min_temperature: Option<f32>,
    pub max_temperature: Option<f32>,
}

/// Return the catalog requirements for the same shortest topology route as `construction_route`.
/// This is a snapshot, not an authorization or availability check.
pub fn construction_route_steps(
    world: &World,
    graph: &str,
    from: &str,
    to: &str,
) -> Result<Option<Vec<ConstructionStepPreview>>, ConstructionRouteError> {
    let catalog = world
        .resource::<Arc<Catalog>>()
        .ok_or(ConstructionRouteError::ModuleUnavailable)?;
    let graph = catalog
        .graphs
        .get(graph)
        .ok_or(ConstructionRouteError::UnknownGraph)?;
    let Some(ids) = route(graph, from, to)? else {
        return Ok(None);
    };
    Ok(Some(
        ids.into_iter()
            .map(|id| {
                let step = graph
                    .transitions
                    .get(&id)
                    .expect("route refers to the same graph");
                ConstructionStepPreview {
                    transition: id,
                    from: step.from.clone(),
                    to: step.to.clone(),
                    duration_ticks: step.duration.get(),
                    materials: step.materials.clone(),
                    tool_quality: step.tool.clone(),
                    range: step.range,
                    movement_limit: step.movement,
                    anchored: step.anchored,
                    min_temperature: step.min_temperature,
                    max_temperature: step.max_temperature,
                }
            })
            .collect(),
    ))
}

/// Totals declared by one structural route. Not a feasibility or authorization result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConstructionRouteSummary {
    pub duration_ticks: u64,
    pub materials: BTreeMap<String, u64>,
    pub tool_qualities: BTreeSet<String>,
}

/// Aggregate declared requirements for the selected shortest-by-steps route.
pub fn construction_route_summary(
    world: &World,
    graph: &str,
    from: &str,
    to: &str,
) -> Result<Option<ConstructionRouteSummary>, ConstructionRouteError> {
    let Some(steps) = construction_route_steps(world, graph, from, to)? else {
        return Ok(None);
    };
    Ok(Some(summarize(&steps)?))
}

fn summarize(
    steps: &[ConstructionStepPreview],
) -> Result<ConstructionRouteSummary, ConstructionRouteError> {
    let mut summary = ConstructionRouteSummary::default();
    for step in steps {
        summary.duration_ticks = summary
            .duration_ticks
            .checked_add(u64::from(step.duration_ticks))
            .ok_or(ConstructionRouteError::SummaryOverflow)?;
        for (material, quantity) in &step.materials {
            let total = summary.materials.entry(material.clone()).or_default();
            *total = total
                .checked_add(u64::from(*quantity))
                .ok_or(ConstructionRouteError::SummaryOverflow)?;
        }
        if let Some(tool) = &step.tool_quality {
            summary.tool_qualities.insert(tool.clone());
        }
    }
    Ok(summary)
}

fn route(
    graph: &Graph,
    from: &str,
    to: &str,
) -> Result<Option<Vec<String>>, ConstructionRouteError> {
    if !graph.nodes.contains_key(from) {
        return Err(ConstructionRouteError::UnknownNode(from.to_owned()));
    }
    if !graph.nodes.contains_key(to) {
        return Err(ConstructionRouteError::UnknownNode(to.to_owned()));
    }
    if from == to {
        return Ok(Some(Vec::new()));
    }
    let mut adjacency: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    for (id, edge) in &graph.transitions {
        adjacency
            .entry(edge.from.as_str())
            .or_default()
            .push((id.as_str(), edge.to.as_str()));
    }
    let mut previous: BTreeMap<&str, Option<(&str, &str)>> = BTreeMap::new();
    let mut pending = VecDeque::new();
    previous.insert(from, None);
    pending.push_back(from);
    while let Some(node) = pending.pop_front() {
        if let Some(edges) = adjacency.get(node) {
            for &(id, next) in edges {
                if previous.contains_key(next) {
                    continue;
                }
                previous.insert(next, Some((node, id)));
                if next == to {
                    let mut cursor = next;
                    let mut path = Vec::new();
                    while let Some(&(parent, step)) = previous.get(cursor).and_then(Option::as_ref)
                    {
                        path.push(step.to_owned());
                        cursor = parent;
                    }
                    path.reverse();
                    return Ok(Some(path));
                }
                pending.push_back(next);
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definitions::Transition;
    use std::num::NonZeroU32;

    fn edge(from: &str, to: &str) -> Transition {
        Transition {
            from: from.into(),
            to: to.into(),
            duration: NonZeroU32::new(1).unwrap(),
            range: 1.0,
            movement: 0.0,
            materials: BTreeMap::new(),
            return_previous_materials: false,
            tool: None,
            anchored: None,
            min_temperature: None,
            max_temperature: None,
        }
    }

    #[test]
    fn summary_accumulates_materials_and_deduplicates_tools() {
        let step = ConstructionStepPreview {
            transition: "one".into(),
            from: "a".into(),
            to: "b".into(),
            duration_ticks: 3,
            materials: BTreeMap::from([("steel".into(), 2)]),
            tool_quality: Some("weld".into()),
            range: 1.0,
            movement_limit: 0.0,
            anchored: None,
            min_temperature: None,
            max_temperature: None,
        };
        let mut other = step.clone();
        other.duration_ticks = 7;
        other.materials.insert("steel".into(), 5);
        other.materials.insert("glass".into(), 1);
        let summary = summarize(&[step, other]).unwrap();
        assert_eq!(summary.duration_ticks, 10);
        assert_eq!(
            summary.materials,
            BTreeMap::from([("steel".into(), 7), ("glass".into(), 1)])
        );
        assert_eq!(summary.tool_qualities, BTreeSet::from(["weld".into()]));
        assert_eq!(summarize(&[]), Ok(ConstructionRouteSummary::default()));
    }

    #[test]
    fn missing_crafting_module_is_reported() {
        let (world, _) = World::builder().build().unwrap();
        assert_eq!(
            construction_route(&world, "graph", "a", "b"),
            Err(ConstructionRouteError::ModuleUnavailable)
        );
    }

    #[test]
    fn shortest_routes_are_directed_deterministic_and_cycle_safe() {
        let mut graph = Graph {
            nodes: ["a", "b", "c", "d", "isolated"]
                .into_iter()
                .map(|n| (n.to_owned(), None))
                .collect(),
            transitions: [
                ("z-long", edge("a", "b")),
                ("a-first", edge("a", "c")),
                ("b-end", edge("b", "d")),
                ("c-end", edge("c", "d")),
                ("loop", edge("c", "a")),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
        };
        assert_eq!(
            route(&graph, "a", "d"),
            Ok(Some(vec!["a-first".into(), "c-end".into()]))
        );
        graph.transitions.insert("z-direct".into(), edge("a", "d"));
        assert_eq!(route(&graph, "a", "d"), Ok(Some(vec!["z-direct".into()])));
        assert_eq!(route(&graph, "d", "a"), Ok(None));
        assert_eq!(route(&graph, "a", "isolated"), Ok(None));
        assert_eq!(route(&graph, "a", "a"), Ok(Some(vec![])));
        assert_eq!(
            route(&graph, "missing", "a"),
            Err(ConstructionRouteError::UnknownNode("missing".into()))
        );
        assert_eq!(
            route(&graph, "a", "missing"),
            Err(ConstructionRouteError::UnknownNode("missing".into()))
        );
    }
}
