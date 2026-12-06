//! Negotiation of version, features and schema before game frames are exchanged.

pub mod wire;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::schema::{ExtensionDescriptor, Schema, TypeDescriptor, WireTypeId, WireTypeIds};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Version {
    pub major: u16,
    pub minor: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OfferedExtension {
    pub name: String,
    pub version: Version,
    pub fingerprint: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Hello {
    pub version: Version,
    pub features: BTreeSet<String>,
    pub extensions: Vec<OfferedExtension>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectedExtension {
    pub descriptor: OfferedExtension,
    pub required: bool,
    pub supported_by_client: bool,
    pub same_fingerprint: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Welcome<'a> {
    pub version: Version,
    pub features: BTreeSet<String>,
    pub extensions: Vec<SelectedExtension>,
    pub descriptors: Vec<(WireTypeId, &'a TypeDescriptor)>,
}

/// Features and exact optional layouts retained from one completed handshake.
pub struct PeerCapabilities {
    features: BTreeSet<String>,
    optional: AcceptedOptionalExtensions,
}

impl PeerCapabilities {
    pub fn has_feature(&self, feature: &str) -> bool {
        self.features.contains(feature)
    }

    pub fn optional_extensions(&self) -> &AcceptedOptionalExtensions {
        &self.optional
    }
}

/// Exact optional extension layouts accepted for one negotiation.
///
/// This value does not change descriptor transmission or gate a live session;
/// the caller must retain it on the associated peer and enforce it when
/// selecting codecs and sending extension data.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AcceptedOptionalExtensions {
    fingerprints: BTreeMap<String, u64>,
}

impl AcceptedOptionalExtensions {
    /// True only for an optional extension offered with the server's exact
    /// major and fingerprint in the negotiation that created this set.
    pub fn contains(&self, extension: &str) -> bool {
        self.fingerprints.contains_key(extension)
    }

    /// Checks a named server descriptor against the accepted optional set.
    /// Unknown types and descriptors belonging to required extensions fail closed.
    pub fn permits_type(&self, schema: &Schema, full_name: &str) -> bool {
        schema.extensions().any(|extension| {
            !extension.required
                && self.fingerprints.get(&extension.name) == Some(&extension.fingerprint())
                && extension.types.iter().any(|ty| ty.full_name == full_name)
        })
    }
}

impl Welcome<'_> {
    fn into_peer_capabilities(self) -> PeerCapabilities {
        let optional = self.accepted_optional_extensions();
        PeerCapabilities {
            features: self.features,
            optional,
        }
    }

    /// Capture optional extension eligibility separately for this peer.
    /// Required extensions retain their existing compatibility rules.
    pub fn accepted_optional_extensions(&self) -> AcceptedOptionalExtensions {
        AcceptedOptionalExtensions {
            fingerprints: self
                .extensions
                .iter()
                .filter(|extension| {
                    !extension.required
                        && extension.supported_by_client
                        && extension.same_fingerprint
                })
                .map(|extension| {
                    (
                        extension.descriptor.name.clone(),
                        extension.descriptor.fingerprint,
                    )
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Reject {
    ProtocolMajor {
        server: u16,
        client: u16,
    },
    RequiredFeature(String),
    DuplicateExtension(String),
    RequiredExtension(String),
    ExtensionMajor {
        name: String,
        server: u16,
        client: u16,
    },
    MissingWireId(String),
}

impl fmt::Display for Reject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProtocolMajor { server, client } => {
                write!(f, "CWP version {client} is incompatible with {server}")
            }
            Self::RequiredFeature(name) => write!(f, "required feature `{name}` is missing"),
            Self::DuplicateExtension(name) => write!(f, "extension `{name}` was offered twice"),
            Self::RequiredExtension(name) => write!(f, "required extension `{name}` is missing"),
            Self::ExtensionMajor {
                name,
                server,
                client,
            } => write!(
                f,
                "version {client} of extension `{name}` is incompatible with {server}"
            ),
            Self::MissingWireId(name) => {
                write!(f, "`{name}` has no wire identifier")
            }
        }
    }
}

impl std::error::Error for Reject {}

/// The server version and table used to check client proposals.
pub struct Negotiator<'a> {
    pub version: Version,
    pub features: &'a BTreeSet<String>,
    pub required_features: &'a BTreeSet<String>,
    pub schema: &'a Schema,
    pub assignments: &'a WireTypeIds,
}

impl<'a> Negotiator<'a> {
    /// Prepares `Welcome` with the server descriptors. The client uses them to skip
    /// unknown fields and types even when the hashes of a compatible version differ.
    pub fn negotiate(&self, hello: &Hello) -> Result<Welcome<'a>, Reject> {
        if self.version.major != hello.version.major {
            return Err(Reject::ProtocolMajor {
                server: self.version.major,
                client: hello.version.major,
            });
        }

        let features: BTreeSet<_> = self
            .features
            .intersection(&hello.features)
            .cloned()
            .collect();
        if let Some(missing) = self.required_features.difference(&features).next() {
            return Err(Reject::RequiredFeature(missing.to_owned()));
        }

        let mut offered = BTreeMap::new();
        for extension in &hello.extensions {
            if offered.insert(extension.name.as_str(), extension).is_some() {
                return Err(Reject::DuplicateExtension(extension.name.clone()));
            }
        }

        // One version per extension name goes into the Welcome: the major the client offered when
        // the server declares it, otherwise the newest. Peers that never offered a second version
        // see the same single entry per name as before.
        let mut selected: BTreeMap<&str, &ExtensionDescriptor> = BTreeMap::new();
        for extension in self.schema.extensions() {
            let offered_major = offered
                .get(extension.name.as_str())
                .map(|client| client.version.major);
            let replace = match selected.get(extension.name.as_str()) {
                None => true,
                Some(previous) => {
                    offered_major != Some(previous.major)
                        && (offered_major == Some(extension.major)
                            || extension.major > previous.major)
                }
            };
            if replace {
                selected.insert(extension.name.as_str(), extension);
            }
        }

        let mut extensions = Vec::new();
        for extension in selected.values().copied() {
            let client = offered.get(extension.name.as_str());
            if extension.required {
                let client =
                    client.ok_or_else(|| Reject::RequiredExtension(extension.name.clone()))?;
                if extension.major != client.version.major {
                    return Err(Reject::ExtensionMajor {
                        name: extension.name.clone(),
                        server: extension.major,
                        client: client.version.major,
                    });
                }
            }
            let fingerprint = extension.fingerprint();
            let supported_by_client =
                client.is_some_and(|client| client.version.major == extension.major);
            extensions.push(SelectedExtension {
                descriptor: OfferedExtension {
                    name: extension.name.clone(),
                    version: Version {
                        major: extension.major,
                        minor: extension.minor,
                    },
                    fingerprint,
                },
                required: extension.required,
                supported_by_client,
                same_fingerprint: supported_by_client
                    && client.is_some_and(|client| {
                        client.version.minor == extension.minor && client.fingerprint == fingerprint
                    }),
            });
        }

        let descriptors = selected
            .values()
            .flat_map(|extension| &extension.types)
            .map(|descriptor| {
                let wire_id = self
                    .assignments
                    .get(&descriptor.full_name)
                    .ok_or_else(|| Reject::MissingWireId(descriptor.full_name.clone()))?;
                Ok((wire_id, descriptor))
            })
            .collect::<Result<_, Reject>>()?;

        Ok(Welcome {
            version: Version {
                major: self.version.major,
                minor: self.version.minor.min(hello.version.minor),
            },
            features,
            extensions,
            descriptors,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Schema, WireTypeIds) {
        let schema = Schema::parse([
            (
                "core.cwps",
                "extension core 1.2 required component Position { x:sint(16) }",
            ),
            (
                "effects.cwps",
                "extension tools.effects 1.0 component Glow { active:bool }",
            ),
        ])
        .unwrap();
        let assignments = WireTypeIds::default().extend(&schema).unwrap();
        (schema, assignments)
    }

    fn features(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn offer(name: &str, major: u16) -> OfferedExtension {
        OfferedExtension {
            name: name.to_owned(),
            version: Version { major, minor: 0 },
            fingerprint: 0,
        }
    }

    #[test]
    fn uses_feature_intersection_and_descriptors_for_older_client() {
        let (schema, assignments) = fixture();
        let server = Negotiator {
            version: Version { major: 1, minor: 2 },
            features: &features(&["core.bitpack", "new"]),
            required_features: &features(&["core.bitpack"]),
            schema: &schema,
            assignments: &assignments,
        };
        let result = server
            .negotiate(&Hello {
                version: Version { major: 1, minor: 1 },
                features: features(&["core.bitpack", "client"]),
                extensions: vec![offer("core", 1)],
            })
            .unwrap();
        assert_eq!(result.version, Version { major: 1, minor: 1 });
        assert_eq!(result.features, features(&["core.bitpack"]));
        assert!(result.extensions[0].supported_by_client);
        assert!(!result.extensions[0].same_fingerprint);
        assert!(!result.extensions[1].supported_by_client);
        assert_eq!(result.descriptors.len(), 2);
    }

    #[test]
    fn rejects_missing_requirements_and_duplicate_extensions() {
        let (schema, assignments) = fixture();
        let server = Negotiator {
            version: Version { major: 1, minor: 2 },
            features: &features(&["core.bitpack"]),
            required_features: &features(&["core.bitpack"]),
            schema: &schema,
            assignments: &assignments,
        };
        let mut hello = Hello {
            version: Version { major: 2, minor: 0 },
            features: BTreeSet::new(),
            extensions: Vec::new(),
        };
        assert_eq!(
            server.negotiate(&hello),
            Err(Reject::ProtocolMajor {
                server: 1,
                client: 2
            })
        );
        hello.version.major = 1;
        assert_eq!(
            server.negotiate(&hello),
            Err(Reject::RequiredFeature("core.bitpack".to_owned()))
        );
        hello.features = features(&["core.bitpack"]);
        assert_eq!(
            server.negotiate(&hello),
            Err(Reject::RequiredExtension("core".to_owned()))
        );
        hello.extensions.push(offer("core", 2));
        assert_eq!(
            server.negotiate(&hello),
            Err(Reject::ExtensionMajor {
                name: "core".to_owned(),
                server: 1,
                client: 2
            })
        );
        hello.extensions.push(offer("core", 1));
        assert_eq!(
            server.negotiate(&hello),
            Err(Reject::DuplicateExtension("core".to_owned()))
        );
    }

    #[test]
    fn optional_layout_acceptance_is_independent_per_negotiation() {
        let (schema, assignments) = fixture();
        let server = Negotiator {
            version: Version { major: 1, minor: 2 },
            features: &features(&["core.bitpack"]),
            required_features: &features(&["core.bitpack"]),
            schema: &schema,
            assignments: &assignments,
        };
        let optional = schema
            .extensions()
            .find(|e| e.name == "tools.effects")
            .unwrap();
        let hello = |extensions| Hello {
            version: Version { major: 1, minor: 2 },
            features: features(&["core.bitpack"]),
            extensions,
        };
        let core_only = server.negotiate(&hello(vec![offer("core", 1)])).unwrap();
        let selected = server
            .negotiate(&hello(vec![
                offer("core", 1),
                OfferedExtension {
                    name: optional.name.clone(),
                    version: Version {
                        major: optional.major,
                        minor: optional.minor,
                    },
                    fingerprint: optional.fingerprint(),
                },
            ]))
            .unwrap();
        let legacy = core_only.accepted_optional_extensions();
        let supported = selected.accepted_optional_extensions();
        assert!(!legacy.contains("tools.effects"));
        assert!(!legacy.permits_type(&schema, "tools.effects.Glow"));
        assert!(supported.contains("tools.effects"));
        assert!(supported.permits_type(&schema, "tools.effects.Glow"));
        assert!(!supported.permits_type(&schema, "core.Position"));
        assert!(!supported.permits_type(&schema, "tools.effects.Unknown"));
        let changed_schema = Schema::parse([(
            "effects.cwps",
            "extension tools.effects 1.0 component Glow { active:bool other:bool }",
        )])
        .unwrap();
        assert!(!supported.permits_type(&changed_schema, "tools.effects.Glow"));
        // Preserve existing Welcome descriptor behavior for both peers.
        assert_eq!(core_only.descriptors, selected.descriptors);
        assert_eq!(core_only.descriptors.len(), 2);

        let mismatched = server
            .negotiate(&hello(vec![offer("core", 1), offer("tools.effects", 1)]))
            .unwrap();
        assert!(
            !mismatched
                .accepted_optional_extensions()
                .contains("tools.effects")
        );
        let wrong_major = server
            .negotiate(&hello(vec![offer("core", 1), offer("tools.effects", 2)]))
            .unwrap();
        assert!(
            !wrong_major
                .accepted_optional_extensions()
                .contains("tools.effects")
        );
        let wrong_minor = server
            .negotiate(&hello(vec![
                offer("core", 1),
                OfferedExtension {
                    name: optional.name.clone(),
                    version: Version {
                        major: optional.major,
                        minor: optional.minor + 1,
                    },
                    fingerprint: optional.fingerprint(),
                },
            ]))
            .unwrap();
        assert!(
            !wrong_minor
                .accepted_optional_extensions()
                .contains("tools.effects")
        );
    }

    #[test]
    fn two_majors_of_one_optional_extension_negotiate_one_per_peer() {
        let schema = Schema::parse([
            (
                "core.cwps",
                "extension core 1.2 required component Position { x:sint(16) }",
            ),
            (
                "grid1.cwps",
                "extension tools.grid 1.0 component Whole { bytes:bytes }",
            ),
            (
                "grid2.cwps",
                "extension tools.grid 2.0 component Manifest { revision:varuint } \
                 message Batch reliable { bytes:bytes }",
            ),
        ])
        .unwrap();
        let assignments = WireTypeIds::default().extend(&schema).unwrap();
        let server = Negotiator {
            version: Version { major: 1, minor: 2 },
            features: &features(&["core.bitpack"]),
            required_features: &features(&["core.bitpack"]),
            schema: &schema,
            assignments: &assignments,
        };
        let version = |major| {
            schema
                .extensions()
                .find(|e| e.name == "tools.grid" && e.major == major)
                .unwrap()
        };
        let exact = |major| {
            let extension = version(major);
            OfferedExtension {
                name: extension.name.clone(),
                version: Version {
                    major: extension.major,
                    minor: extension.minor,
                },
                fingerprint: extension.fingerprint(),
            }
        };
        let hello = |extensions| Hello {
            version: Version { major: 1, minor: 2 },
            features: features(&["core.bitpack"]),
            extensions,
        };
        let names = |welcome: &Welcome<'_>| {
            welcome
                .descriptors
                .iter()
                .map(|(_, descriptor)| descriptor.full_name.clone())
                .collect::<Vec<_>>()
        };

        let old = server
            .negotiate(&hello(vec![offer("core", 1), exact(1)]))
            .unwrap();
        assert_eq!(old.extensions.len(), 2);
        assert_eq!(old.extensions[1].descriptor.version.major, 1);
        assert!(old.extensions[1].same_fingerprint);
        assert_eq!(names(&old), ["core.Position", "tools.grid.Whole"]);
        let accepted = old.accepted_optional_extensions();
        assert!(accepted.permits_type(&schema, "tools.grid.Whole"));
        assert!(!accepted.permits_type(&schema, "tools.grid.Batch"));

        let new = server
            .negotiate(&hello(vec![offer("core", 1), exact(2)]))
            .unwrap();
        assert_eq!(new.extensions[1].descriptor.version.major, 2);
        assert_eq!(
            names(&new),
            ["core.Position", "tools.grid.Manifest", "tools.grid.Batch"]
        );
        let accepted = new.accepted_optional_extensions();
        assert!(accepted.permits_type(&schema, "tools.grid.Batch"));
        assert!(!accepted.permits_type(&schema, "tools.grid.Whole"));

        // A peer without the extension, or with an unknown major, sees only the newest version.
        for offers in [
            vec![offer("core", 1)],
            vec![offer("core", 1), offer("tools.grid", 7)],
        ] {
            let other = server.negotiate(&hello(offers)).unwrap();
            assert_eq!(other.extensions.len(), 2);
            assert_eq!(other.extensions[1].descriptor.version.major, 2);
            assert!(!other.extensions[1].supported_by_client);
            assert!(other.accepted_optional_extensions().fingerprints.is_empty());
        }

        // The same major twice and a second version of a required extension stay invalid.
        assert!(
            Schema::parse([
                ("a.cwps", "extension tools.grid 2.0"),
                ("b.cwps", "extension tools.grid 2.1"),
            ])
            .is_err()
        );
        assert!(
            Schema::parse([
                ("a.cwps", "extension core 1.0 required"),
                ("b.cwps", "extension core 2.0 required"),
            ])
            .is_err()
        );
        assert!(
            Schema::parse([
                (
                    "a.cwps",
                    "extension tools.grid 1.0 component Same { a:bool }"
                ),
                (
                    "b.cwps",
                    "extension tools.grid 2.0 component Same { a:bool }"
                ),
            ])
            .is_err()
        );
    }
}
