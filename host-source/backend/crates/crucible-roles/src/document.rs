use crucible_access::access_admin::{AccessIdentityProvider, CardIdentity};
use crucible_ecs::{Component, NetworkPolicy};
use crucible_ecs::{EntityUid, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_proto::FieldType;

pub const ROLE_DOCUMENT_COMPONENT: &str = "RoleDocument";

/// Public document details. Hidden assignments are stored separately in the mind.
#[derive(Default)]
pub struct RoleDocument {
    pub holder: Option<String>,
    pub title: Option<String>,
    pub role: String,
    pub department: String,
    pub icon: String,
}

impl Component for RoleDocument {}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.resource(AccessIdentityProvider {
        read: read_identity,
        write: write_identity,
    });
    ctx.component(
        ComponentSpec::<RoleDocument>::new(ROLE_DOCUMENT_COMPONENT)
            .field("role", FieldType::String)
            .field("department", FieldType::String)
            .field("icon", FieldType::String)
            .network(NetworkPolicy::AllViewers)
            .from_prototype(|data| {
                Ok(RoleDocument {
                    holder: None,
                    title: None,
                    role: super::prototypes::component_text(data, "role")?,
                    department: super::prototypes::component_text(data, "department")?,
                    icon: super::prototypes::component_text(data, "icon")?,
                })
            }),
    );
}

fn read_identity(world: &World, card: EntityUid) -> Option<CardIdentity> {
    world
        .get::<RoleDocument>(card)
        .map(|document| CardIdentity {
            holder: document.holder.clone(),
            title: document.title.clone(),
            role: document.role.clone(),
        })
}

fn write_identity(world: &mut World, card: EntityUid, identity: CardIdentity) {
    if let Some(document) = world.get_mut::<RoleDocument>(card) {
        document.holder = identity.holder;
        document.title = identity.title;
        world.dirty::<RoleDocument>(card);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_provider_updates_holder_and_title_without_changing_role() {
        let mut world = World::new();
        let card = world.spawn();
        world
            .add_component(
                card,
                RoleDocument {
                    holder: Some("Before".into()),
                    title: None,
                    role: "Passenger".into(),
                    department: "Civilian".into(),
                    icon: "Passenger".into(),
                },
            )
            .unwrap();
        let mut identity = read_identity(&world, card).unwrap();
        identity.holder = Some("Ada Reyes".into());
        identity.title = Some("Deckhand".into());
        write_identity(&mut world, card, identity);
        let document = world.get::<RoleDocument>(card).unwrap();
        assert_eq!(document.holder.as_deref(), Some("Ada Reyes"));
        assert_eq!(document.title.as_deref(), Some("Deckhand"));
        assert_eq!(document.role, "Passenger");
        assert_eq!(document.department, "Civilian");
        assert_eq!(document.icon, "Passenger");
    }
}
