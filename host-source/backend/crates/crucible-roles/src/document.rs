use crucible_ecs::{Component, NetworkPolicy};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_proto::FieldType;

pub const ROLE_DOCUMENT_COMPONENT: &str = "RoleDocument";

/// Public document details. Hidden assignments are stored separately in the mind.
#[derive(Default)]
pub struct RoleDocument {
    pub holder: Option<String>,
    pub role: String,
    pub department: String,
    pub icon: String,
}

impl Component for RoleDocument {}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<RoleDocument>::new(ROLE_DOCUMENT_COMPONENT)
            .field("role", FieldType::String)
            .field("department", FieldType::String)
            .field("icon", FieldType::String)
            .network(NetworkPolicy::AllViewers)
            .from_prototype(|data| {
                Ok(RoleDocument {
                    holder: None,
                    role: super::prototypes::component_text(data, "role")?,
                    department: super::prototypes::component_text(data, "department")?,
                    icon: super::prototypes::component_text(data, "icon")?,
                })
            }),
    );
}
