//! Product schema and explicit bindings of neutral components.

use std::fmt;

use crucible_cwp::schema::{IdAssignmentError, Schema, SchemaError, WireTypeIds};

pub const CORE_SCHEMA: &str = include_str!("../schema/core.cwps");
pub const CORE_WIRE_IDS: &str = include_str!("../schema/wire-ids.txt");
pub const CORE_COMPONENT_BINDINGS: &[(&str, &str)] = &[
    ("Map", "core.Map"),
    ("Transform", "core.LocalTransform"),
    ("Physics", "core.Motion"),
];

#[derive(Debug)]
pub enum ProductSchemaError {
    Schema(SchemaError),
    Assignment(IdAssignmentError),
    MissingAssignment(String),
}

impl fmt::Display for ProductSchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Schema(error) => write!(f, "{error}"),
            Self::Assignment(error) => write!(f, "{error}"),
            Self::MissingAssignment(name) => {
                write!(f, "{name} has no pinned ID in wire-ids.txt")
            }
        }
    }
}

impl std::error::Error for ProductSchemaError {}

/// Loads the product IDL and the pinned assignments.
pub fn product_schema() -> Result<(Schema, WireTypeIds), ProductSchemaError> {
    locked_schema([("core.cwps", CORE_SCHEMA)], CORE_WIRE_IDS)
}

pub(crate) fn locked_schema<'a>(
    sources: impl IntoIterator<Item = (&'a str, &'a str)>,
    lock: &str,
) -> Result<(Schema, WireTypeIds), ProductSchemaError> {
    let schema = Schema::parse(sources).map_err(ProductSchemaError::Schema)?;
    let ids = WireTypeIds::from_lock(lock).map_err(ProductSchemaError::Assignment)?;
    let resolved = ids
        .extend(&schema)
        .map_err(ProductSchemaError::Assignment)?;
    if resolved != ids {
        let missing = schema
            .types()
            .find(|ty| ids.get(&ty.full_name).is_none())
            .expect("extend added the assignment");
        return Err(ProductSchemaError::MissingAssignment(
            missing.full_name.clone(),
        ));
    }
    Ok((schema, ids))
}
