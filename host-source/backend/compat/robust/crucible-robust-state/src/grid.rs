//! Tile grid in the client's form: `ChunkDatum` chunks, chunk fixtures and `CachedBounds`
//! (robust-protocol §13.8).
//!
//! - A chunk's tiles go on the wire by index **x · ChunkSize + y** (the outer loop is over x); in the core they are
//!   row by row (`y · ChunkSize + x`), so the adapter reorders them.
//! - A core tile ID is translated into the client ID by prototype identifier through `schema/tiles.json`.
//! - Chunk fixtures (without them the client silently does not draw the grid or anything on it) are built by the adapter itself from
//!   rectangles of non-empty tiles: row segments merged vertically; the ID is `grid_chunk-{L}-{B}`
//!   (the lower-left tile of the rectangle in grid tiles), the rectangle polygon shrunk by
//!   0.01 on each side (`physics.grid_fixture_enlargement` = −0.01), radius 0.01, layer and mask are
//!   bit 31, density 800, friction 0.4, restitution 0.1. Matching the reference is not required;
//!   what is required is that the IDs agree in `ChunkDatum.Fixtures` and in the grid's `Fixtures` state.

use crucible_map::{MapGrid, Vector2i};

use crate::client_value::ClientValue;

/// Shrinking of the fixture rectangle on each side (`physics.grid_fixture_enlargement` = −0.01).
pub const FIXTURE_SHRINK: f32 = 0.01;
/// Radius of the chunk fixture polygon.
pub const POLYGON_RADIUS: f32 = 0.01;
/// Collision layer and mask of grid fixtures: bit 31 (as an `int`, −2,147,483,648).
pub const GRID_COLLISION_BITS: i64 = i32::MIN as i64;

/// Fixture polygon type (full name in the client schema).
pub const POLYGON_SHAPE: &str = "Robust.Shared.Physics.Collision.Shapes.PolygonShape";

/// Rectangle of non-empty tiles in **chunk** tiles: `[left, right) × [bottom, top)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileRect {
    pub left: i32,
    pub bottom: i32,
    pub right: i32,
    pub top: i32,
}

/// Rectangles of non-empty tiles of a chunk: each row yields contiguous segments, then segments with
/// identical bounds in neighboring rows are merged vertically. `filled(x, y)` tells whether the
/// tile at the given local chunk coordinates is non-empty.
pub fn chunk_rects(size: i32, filled: impl Fn(i32, i32) -> bool) -> Vec<TileRect> {
    let mut done: Vec<TileRect> = Vec::new();
    let mut open: Vec<TileRect> = Vec::new();
    for y in 0..size {
        let mut runs = Vec::new();
        let mut x = 0;
        while x < size {
            if filled(x, y) {
                let start = x;
                while x < size && filled(x, y) {
                    x += 1;
                }
                runs.push((start, x));
            } else {
                x += 1;
            }
        }
        let mut next = Vec::with_capacity(runs.len());
        for (left, right) in runs {
            match open
                .iter()
                .position(|r| r.left == left && r.right == right && r.top == y)
            {
                Some(i) => {
                    let mut rect = open.swap_remove(i);
                    rect.top = y + 1;
                    next.push(rect);
                }
                None => next.push(TileRect {
                    left,
                    bottom: y,
                    right,
                    top: y + 1,
                }),
            }
        }
        done.append(&mut open);
        open = next;
    }
    done.append(&mut open);
    done.sort_by_key(|r| (r.bottom, r.left));
    done
}

/// Chunk fixture: ID and rectangle in grid tiles.
#[derive(Clone, Debug, PartialEq)]
pub struct ChunkFixture {
    pub id: String,
    /// Rectangle in grid tiles.
    pub rect: TileRect,
}

/// Fixture ID from the grid's lower-left tile: `grid_chunk-{L}-{B}`, the minus sign as is.
pub fn fixture_id(left: i32, bottom: i32) -> String {
    format!("grid_chunk-{left}-{bottom}")
}

/// Grid chunk in the client's form.
#[derive(Clone, Debug, PartialEq)]
pub struct ClientChunk {
    pub index: Vector2i,
    /// Tiles by index x · ChunkSize + y: (client tile ID, flags, variant, rotation/mirroring).
    pub tiles: Vec<(i32, u8, u8, u8)>,
    pub fixtures: Vec<ChunkFixture>,
    /// Union of rectangles in chunk tiles.
    pub bounds: TileRect,
}

/// Grid chunks in the client's form; `client_tile` translates a core tile ID into the client ID. Chunks without
/// non-empty tiles are not returned (a debug-build client crashes on them).
pub fn client_chunks(grid: &MapGrid, client_tile: impl Fn(i32) -> i32) -> Vec<ClientChunk> {
    let size = i32::from(grid.chunk_size());
    let mut out = Vec::new();
    for (index, chunk) in grid.chunks() {
        let core = chunk.tiles();
        let at = |x: i32, y: i32| core[(y * size + x) as usize];
        let rects = chunk_rects(size, |x, y| !at(x, y).is_empty());
        if rects.is_empty() {
            continue;
        }
        let mut tiles = Vec::with_capacity(core.len());
        for x in 0..size {
            for y in 0..size {
                let t = at(x, y);
                let id = if t.is_empty() {
                    0
                } else {
                    client_tile(t.type_id)
                };
                tiles.push((id, t.flags, t.variant, t.rotation_mirroring));
            }
        }
        let bounds = TileRect {
            left: rects.iter().map(|r| r.left).min().unwrap_or(0),
            bottom: rects.iter().map(|r| r.bottom).min().unwrap_or(0),
            right: rects.iter().map(|r| r.right).max().unwrap_or(0),
            top: rects.iter().map(|r| r.top).max().unwrap_or(0),
        };
        let (ox, oy) = (index.x * size, index.y * size);
        let fixtures = rects
            .iter()
            .map(|r| {
                let rect = TileRect {
                    left: ox + r.left,
                    bottom: oy + r.bottom,
                    right: ox + r.right,
                    top: oy + r.top,
                };
                ChunkFixture {
                    id: fixture_id(rect.left, rect.bottom),
                    rect,
                }
            })
            .collect();
        out.push(ClientChunk {
            index,
            tiles,
            fixtures,
            bounds,
        });
    }
    out
}

fn vector2i(x: i32, y: i32) -> ClientValue {
    ClientValue::Struct(vec![
        ("X", ClientValue::Int(x.into())),
        ("Y", ClientValue::Int(y.into())),
    ])
}

/// `Box2i` with all fields of the explicit layout consistent with each other.
pub fn box2i(r: TileRect) -> ClientValue {
    ClientValue::Struct(vec![
        ("_left", ClientValue::Int(r.left.into())),
        ("_bottom", ClientValue::Int(r.bottom.into())),
        ("_right", ClientValue::Int(r.right.into())),
        ("_top", ClientValue::Int(r.top.into())),
        ("_bottomLeft", vector2i(r.left, r.bottom)),
        ("_topRight", vector2i(r.right, r.top)),
    ])
}

/// `ChunkDatum` of a chunk.
pub fn chunk_datum(chunk: &ClientChunk) -> ClientValue {
    ClientValue::Struct(vec![
        ("CachedBounds", box2i(chunk.bounds)),
        (
            "Fixtures",
            ClientValue::List(
                chunk
                    .fixtures
                    .iter()
                    .map(|f| ClientValue::Str(f.id.clone()))
                    .collect(),
            ),
        ),
        (
            "TileData",
            ClientValue::List(
                chunk
                    .tiles
                    .iter()
                    .map(|&(id, flags, variant, rm)| {
                        ClientValue::Struct(vec![
                            ("TypeId", ClientValue::Int(id.into())),
                            ("Flags", ClientValue::UInt(flags.into())),
                            ("Variant", ClientValue::UInt(variant.into())),
                            ("RotationMirroring", ClientValue::UInt(rm.into())),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
}

/// Dictionary "chunk index → `ChunkDatum`".
pub fn chunk_map(chunks: &[ClientChunk]) -> ClientValue {
    ClientValue::Map(
        chunks
            .iter()
            .map(|c| (vector2i(c.index.x, c.index.y), chunk_datum(c)))
            .collect(),
    )
}

/// Chunk fixture in the shape of the client's `Fixture` (the rectangle polygon).
pub fn fixture_value(rect: TileRect) -> ClientValue {
    let (l, b) = (
        rect.left as f32 + FIXTURE_SHRINK,
        rect.bottom as f32 + FIXTURE_SHRINK,
    );
    let (r, t) = (
        rect.right as f32 - FIXTURE_SHRINK,
        rect.top as f32 - FIXTURE_SHRINK,
    );
    let v = |x: f32, y: f32| ClientValue::Vec2([x, y]);
    let polygon = ClientValue::Struct(vec![
        ("Centroid", v((l + r) / 2.0, (b + t) / 2.0)),
        ("Radius", ClientValue::F32(POLYGON_RADIUS)),
        // Normal i is to the edge from vertex i to i + 1 (counter-clockwise traversal).
        (
            "Normals",
            ClientValue::List(vec![v(0.0, -1.0), v(1.0, 0.0), v(0.0, 1.0), v(-1.0, 0.0)]),
        ),
        (
            "Vertices",
            ClientValue::List(vec![v(l, b), v(r, b), v(r, t), v(l, t)]),
        ),
    ]);
    ClientValue::Struct(vec![
        ("Shape", ClientValue::typed(POLYGON_SHAPE, polygon)),
        ("CollisionLayer", ClientValue::Int(GRID_COLLISION_BITS)),
        ("CollisionMask", ClientValue::Int(GRID_COLLISION_BITS)),
        ("Density", ClientValue::F32(800.0)),
        ("Friction", ClientValue::F32(0.4)),
        ("Hard", ClientValue::Bool(true)),
        ("Restitution", ClientValue::F32(0.1)),
    ])
}

/// `Fixtures` state of a grid: all fixtures of its chunks by ID.
pub fn grid_fixtures(chunks: &[ClientChunk]) -> ClientValue {
    ClientValue::Struct(vec![(
        "Fixtures",
        ClientValue::Map(
            chunks
                .iter()
                .flat_map(|c| c.fixtures.iter())
                .map(|f| (ClientValue::Str(f.id.clone()), fixture_value(f.rect)))
                .collect(),
        ),
    )])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_merge_into_rectangles() {
        // A 3×2 room and a separate tile on the right of the second row.
        let filled = |x: i32, y: i32| (x < 3 && y < 2) || (x == 5 && y == 1);
        let rects = chunk_rects(16, filled);
        assert_eq!(
            rects,
            vec![
                TileRect {
                    left: 0,
                    bottom: 0,
                    right: 3,
                    top: 2
                },
                TileRect {
                    left: 5,
                    bottom: 1,
                    right: 6,
                    top: 2
                },
            ]
        );
    }

    #[test]
    fn different_runs_do_not_merge() {
        let filled = |x: i32, y: i32| (y == 0 && x < 4) || (y == 1 && x < 2);
        let rects = chunk_rects(4, filled);
        assert_eq!(rects.len(), 2);
        assert!(rects.contains(&TileRect {
            left: 0,
            bottom: 0,
            right: 4,
            top: 1
        }));
        assert!(rects.contains(&TileRect {
            left: 0,
            bottom: 1,
            right: 2,
            top: 2
        }));
    }

    #[test]
    fn negative_fixture_ids_keep_minus() {
        assert_eq!(fixture_id(-10, -16), "grid_chunk--10--16");
        assert_eq!(fixture_id(0, 7), "grid_chunk-0-7");
    }

    #[test]
    fn empty_grid_has_no_chunks() {
        assert!(client_chunks(&MapGrid::new(16), |id| id).is_empty());
    }
}
