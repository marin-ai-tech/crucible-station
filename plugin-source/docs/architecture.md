# Station plugin architecture

The operator installs a versioned archive containing a native component and data. The host verifies the selected package before loading its library. Game rules run in the host's authoritative simulation and use its standard modules. The signed library supplies the narrow native callback and preset boundary. The host-side adapter handles ECS integration, maps and network replication.

```mermaid
flowchart LR
    operator[Operator] --> admin[Crucible Admin]
    archive[Signed Station archive] --> installer[Package verifier and installer]
    admin --> installer
    installer --> store[Versioned package store]
    store --> loader[Host admission and loader]
    loader --> native[Native callback and preset]
    loader --> data[Maps and prototypes]
    native --> host[Crucible simulation]
    data --> host
    host --> client[Compatible game clients]
    host --> metrics[Status and tick history]
    metrics --> admin
    store --> panel[Verified panel descriptor]
    panel --> admin
```

The Plugins section and the signed panel descriptor need the Crucible Core 0.2.0 administrator together with Station 0.87.0. Core 0.2.1 lies inside the declared compatibility range. An operator configures the store, the incoming archives and the public trust anchors. The installer takes a shared lease for preparation and an exclusive lease when changing the selection. The host holds a shared lease while it uses a package. Selecting a version takes effect on a later start, where the loader verifies the package again. Round recovery also requires the matching host and preserved state.

The admin panel declares text and typed fields. The console owns the renderer and maps host fields to snapshots with the matching package identity. The native plugin runs with host privileges. A signature establishes the configured signer's approval of the package bytes. Host isolation and release approval are separate decisions. Isolating a native plugin from the host process for production use has not been decided, so treat a Station package as trusted code and install only packages whose signer you trust.
