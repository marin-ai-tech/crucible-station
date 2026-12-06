//! Projection of an entity's physics fixtures after a change on the server.

use crucible_physics::ecs::Fixtures;
use crucible_physics::{Fixture, Shape, Vec2};

use crate::client_value::ClientValue as V;

pub(crate) const CIRCLE_SHAPE: &str = "Robust.Shared.Physics.Collision.Shapes.PhysShapeCircle";

fn vector(vector: Vec2) -> V {
    V::Vec2([vector.x, vector.y])
}

fn fixture(fixture: &Fixture) -> V {
    let shape = match fixture.shape {
        Shape::Circle(circle) => V::typed(
            CIRCLE_SHAPE,
            V::Struct(vec![
                ("Radius", V::F32(circle.radius)),
                ("Position", vector(circle.position)),
            ]),
        ),
        Shape::Polygon(polygon) => V::typed(
            crate::grid::POLYGON_SHAPE,
            V::Struct(vec![
                ("Centroid", vector(fixture.shape.mass(1.0).center)),
                ("Radius", V::F32(polygon.radius)),
                (
                    "Normals",
                    V::List(polygon.normals().iter().copied().map(vector).collect()),
                ),
                (
                    "Vertices",
                    V::List(polygon.vertices().iter().copied().map(vector).collect()),
                ),
            ]),
        ),
    };
    V::Struct(vec![
        ("Shape", shape),
        (
            "CollisionLayer",
            V::Int((fixture.collision_layer as i32).into()),
        ),
        (
            "CollisionMask",
            V::Int((fixture.collision_mask as i32).into()),
        ),
        ("Density", V::F32(fixture.density)),
        ("Friction", V::F32(fixture.friction)),
        ("Hard", V::Bool(fixture.hard)),
        ("Restitution", V::F32(fixture.restitution)),
    ])
}

pub(crate) fn client_state(fixtures: &Fixtures) -> V {
    let entries = fixtures
        .fixtures
        .iter()
        .map(|(id, live)| (V::Str(id.clone()), fixture(live)))
        .collect();
    V::Struct(vec![("Fixtures", V::Map(entries))])
}
