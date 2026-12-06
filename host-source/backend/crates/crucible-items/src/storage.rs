//! Placement of rectangular items in grid storage.

use std::collections::BTreeMap;
use std::fmt;

use crucible_ecs::EntityUid;

/// Width and height of a rectangle in cells.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ItemSize {
    pub width: u16,
    pub height: u16,
}

impl ItemSize {
    fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// The top-left cell with a zero-based origin.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GridPosition {
    pub x: u16,
    pub y: u16,
}

/// The position and size of a placed item.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StoredItem {
    pub position: GridPosition,
    pub size: ItemSize,
}

/// The reason a grid could not be created or an item could not be placed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StorageError {
    EmptySize,
    AlreadyStored,
    OutOfBounds,
    Occupied,
}

impl fmt::Display for StorageError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::EmptySize => "the width and height must be greater than zero",
            Self::AlreadyStored => "the item is already placed in the storage",
            Self::OutOfBounds => "the item extends beyond the storage bounds",
            Self::Occupied => "the storage cells are occupied by another item",
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for StorageError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Rectangle {
    start: GridPosition,
    end: GridPosition,
}

impl Rectangle {
    fn new(start: GridPosition, size: ItemSize) -> Option<Self> {
        let end = GridPosition {
            x: start.x.checked_add(size.width)?,
            y: start.y.checked_add(size.height)?,
        };
        Some(Self { start, end })
    }

    fn overlaps(self, other: Self) -> bool {
        self.start.x < other.end.x
            && other.start.x < self.end.x
            && self.overlaps_rows(other.start.y, other.end.y)
    }

    fn overlaps_rows(self, top: u16, bottom: u16) -> bool {
        self.start.y < bottom && top < self.end.y
    }

    fn stored_item(self) -> StoredItem {
        StoredItem {
            position: self.start,
            size: ItemSize {
                width: self.end.x - self.start.x,
                height: self.end.y - self.start.y,
            },
        }
    }
}

/// Storage geometry. The owner is responsible for the existence of entities and the removal of their records.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StorageGrid {
    size: ItemSize,
    items: BTreeMap<EntityUid, Rectangle>,
}

impl StorageGrid {
    /// Creates an empty storage with non-zero width and height.
    pub fn new(width: u16, height: u16) -> Result<Self, StorageError> {
        let size = ItemSize { width, height };
        if size.is_empty() {
            return Err(StorageError::EmptySize);
        }
        Ok(Self {
            size,
            items: BTreeMap::new(),
        })
    }

    pub fn size(&self) -> ItemSize {
        self.size
    }

    pub fn get(&self, item: EntityUid) -> Option<StoredItem> {
        self.items
            .get(&item)
            .map(|rectangle| rectangle.stored_item())
    }

    pub fn items(&self) -> impl Iterator<Item = (EntityUid, StoredItem)> + '_ {
        self.items
            .iter()
            .map(|(&uid, rectangle)| (uid, rectangle.stored_item()))
    }

    /// Places an item if it is entirely within bounds and its cells are free.
    /// On refusal the storage contents are kept.
    pub fn insert(
        &mut self,
        item: EntityUid,
        size: ItemSize,
        position: GridPosition,
    ) -> Result<(), StorageError> {
        if size.is_empty() {
            return Err(StorageError::EmptySize);
        }
        if self.items.contains_key(&item) {
            return Err(StorageError::AlreadyStored);
        }
        let rectangle = self.checked_rectangle(size, position, None)?;
        self.items.insert(item, rectangle);
        Ok(())
    }

    /// Places or moves one item, checking the result before the grid is changed.
    pub(crate) fn place(
        &mut self,
        item: EntityUid,
        size: ItemSize,
        position: GridPosition,
    ) -> Result<(), StorageError> {
        let rectangle = self.checked_rectangle(size, position, Some(item))?;
        self.items.insert(item, rectangle);
        Ok(())
    }

    fn checked_rectangle(
        &self,
        size: ItemSize,
        position: GridPosition,
        except: Option<EntityUid>,
    ) -> Result<Rectangle, StorageError> {
        if size.is_empty() {
            return Err(StorageError::EmptySize);
        }
        let rectangle = Rectangle::new(position, size).ok_or(StorageError::OutOfBounds)?;
        if rectangle.end.x > self.size.width || rectangle.end.y > self.size.height {
            return Err(StorageError::OutOfBounds);
        }
        if self
            .items
            .iter()
            .any(|(&item, placed)| Some(item) != except && placed.overlaps(rectangle))
        {
            return Err(StorageError::Occupied);
        }
        Ok(rectangle)
    }

    /// Releases the cells of an item found by its full ECS identifier.
    pub fn remove(&mut self, item: EntityUid) -> Option<StoredItem> {
        self.items.remove(&item).map(Rectangle::stored_item)
    }

    /// Finds the first valid position in ascending row order, then column.
    pub fn first_fit(&self, size: ItemSize) -> Option<GridPosition> {
        self.first_fit_except(size, None)
    }

    pub(crate) fn first_fit_except(
        &self,
        size: ItemSize,
        except: Option<EntityUid>,
    ) -> Option<GridPosition> {
        if size.is_empty() {
            return None;
        }
        let max_x = self.size.width.checked_sub(size.width)?;
        let max_y = self.size.height.checked_sub(size.height)?;

        let mut rectangles: Vec<_> = self
            .items
            .iter()
            .filter_map(|(&item, rectangle)| (Some(item) != except).then_some(rectangle))
            .collect();
        rectangles.sort_unstable_by_key(|rectangle| rectangle.start.x);

        let mut y = 0;
        while y <= max_y {
            let bottom = y + size.height;
            let mut x = 0;
            let mut next_y = self.size.height;
            for rectangle in &rectangles {
                if !rectangle.overlaps_rows(y, bottom) {
                    continue;
                }
                if size.width <= rectangle.start.x.saturating_sub(x) {
                    return Some(GridPosition { x, y });
                }
                x = x.max(rectangle.end.x);
                next_y = next_y.min(rectangle.end.y);
                if x > max_x {
                    break;
                }
            }
            if x <= max_x {
                return Some(GridPosition { x, y });
            }
            // These rectangles remain an obstacle until at least one of them ends.
            y = next_y;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use crucible_ecs::World;

    use super::*;

    fn size(width: u16, height: u16) -> ItemSize {
        ItemSize { width, height }
    }

    fn position(x: u16, y: u16) -> GridPosition {
        GridPosition { x, y }
    }

    #[test]
    fn rectangles_can_touch_and_remove_frees_their_cells() {
        let mut world = World::new();
        let left = world.spawn();
        let right = world.spawn();
        let mut grid = StorageGrid::new(5, 2).unwrap();
        assert_eq!(grid.size(), size(5, 2));

        grid.insert(left, size(2, 2), position(0, 0)).unwrap();
        grid.insert(right, size(3, 2), position(2, 0)).unwrap();
        assert_eq!(grid.first_fit(size(1, 1)), None);
        assert_eq!(
            grid.remove(left),
            Some(StoredItem {
                position: position(0, 0),
                size: size(2, 2),
            })
        );
        assert_eq!(grid.first_fit(size(2, 2)), Some(position(0, 0)));
        assert_eq!(grid.remove(left), None);
    }

    #[test]
    fn rejected_insertions_preserve_existing_placements() {
        let mut world = World::new();
        let first = world.spawn();
        let second = world.spawn();
        let mut grid = StorageGrid::new(5, 5).unwrap();
        grid.insert(first, size(2, 2), position(0, 0)).unwrap();
        let original = grid.clone();

        assert_eq!(
            grid.insert(first, size(1, 1), position(4, 4)),
            Err(StorageError::AlreadyStored)
        );
        assert_eq!(
            grid.insert(second, size(2, 2), position(1, 1)),
            Err(StorageError::Occupied)
        );
        assert_eq!(
            grid.insert(second, size(2, 2), position(4, 4)),
            Err(StorageError::OutOfBounds)
        );
        assert_eq!(
            grid.insert(second, size(1, 0), position(0, 0)),
            Err(StorageError::EmptySize)
        );
        assert_eq!(grid, original);
        assert_eq!(grid.get(second), None);
        assert_eq!(StorageGrid::new(0, 1), Err(StorageError::EmptySize));
        assert_eq!(StorageGrid::new(1, 0), Err(StorageError::EmptySize));
        assert_eq!(grid.first_fit(size(0, 1)), None);
        assert_eq!(grid.first_fit(size(6, 1)), None);
    }

    #[test]
    fn first_fit_prefers_earlier_rows_and_then_leftmost_column() {
        let mut world = World::new();
        let mut grid = StorageGrid::new(7, 5).unwrap();
        grid.insert(world.spawn(), size(1, 1), position(0, 0))
            .unwrap();
        grid.insert(world.spawn(), size(1, 2), position(4, 0))
            .unwrap();
        assert_eq!(grid.first_fit(size(2, 2)), Some(position(1, 0)));
        grid.insert(world.spawn(), size(3, 3), position(1, 0))
            .unwrap();
        assert_eq!(grid.first_fit(size(2, 2)), Some(position(5, 0)));
        grid.insert(world.spawn(), size(2, 1), position(5, 1))
            .unwrap();
        assert_eq!(grid.first_fit(size(2, 2)), Some(position(4, 2)));
    }

    #[test]
    fn first_fit_handles_maximum_grid_dimensions() {
        let mut world = World::new();
        let fill = world.spawn();
        let last = world.spawn();
        let edge = u16::MAX;
        let mut grid = StorageGrid::new(edge, edge).unwrap();
        grid.insert(fill, size(edge, edge - 1), position(0, 0))
            .unwrap();
        assert_eq!(grid.first_fit(size(edge, 1)), Some(position(0, edge - 1)));
        assert_eq!(grid.first_fit(size(1, 2)), None);
        assert_eq!(
            grid.insert(last, size(1, 2), position(edge - 1, edge - 1)),
            Err(StorageError::OutOfBounds)
        );
        grid.insert(last, size(1, 1), position(edge - 1, edge - 1))
            .unwrap();
        assert_eq!(grid.first_fit(size(edge, 1)), None);
    }

    #[test]
    fn stale_generation_cannot_remove_new_entities_placement() {
        let mut world = World::new();
        let stale = world.spawn();
        assert!(world.delete(stale));
        let item = world.spawn();
        assert_eq!(stale.index(), item.index());
        assert_ne!(stale, item);

        let mut grid = StorageGrid::new(1, 1).unwrap();
        grid.insert(item, size(1, 1), position(0, 0)).unwrap();
        assert_eq!(grid.get(stale), None);
        assert_eq!(grid.remove(stale), None);
        assert_eq!(grid.first_fit(size(1, 1)), None);
        assert_eq!(grid.get(item), grid.remove(item));
    }
}
