# Third-party notices

This file records notices for code adapted from other projects. The backend is distributed under `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`).

Requirements

- Record upstream source and verbatim notices in each adapted file. See `docs/architecture/provenance-headers.md` for the format.
- List each adapted file under its upstream project. The `tools/ci/provenance-headers.mjs` check enforces this.
- Adapt Robust.\* files classified as `mit` by `tools/provenance` (project provenance policy). Exclude files licensed under Ms-PL, MPL or the GPL family.
- Preserve exact notices, including “Space Station 14 Contributors” (project provenance policy).
- Use `cargo deny` to check the licenses of crates.io dependencies.

Use the following template to add an upstream project.

## Section template

Copy the entire section and use the upstream project name as the heading.

```markdown
## RobustToolbox

- **Repository:** https://github.com/space-wizards/RobustToolbox
- **Version:** v294.0.3
- **License:** MIT. Retain any Zlib headers and mark modified files.

### Notice

    Copyright (c) 2019 Space Station 14 Contributors

    Permission is hereby granted, free of charge, … (full notice verbatim)

### Adapted files

| Backend file | Upstream path | Adaptation |
|---|---|---|
| `backend/crates/<crate>/src/<file>.rs` | `Robust.Shared/<path>.cs` | Rust port |
```

Use a separate subsection for each distinct notice, including notices that apply to different files from an upstream project.

<!-- Actual notices begin below this line. -->

## RobustToolbox

- **Repository:** https://github.com/space-wizards/RobustToolbox
- **Version:** v294.0.3
- **License:** MIT, with additional Zlib notices for Farseer Physics Engine and Box2D and an MIT notice for Box2D by Erin Catto. Modified files carry `modified: yes` and “ALTERED SOURCE VERSION” in their headers.
- **Provenance classification:** `mit` for all adapted files, as recorded in `backend/crates/crucible-physics/provenance/robust-v294.0.3.md`.

### Notice

    Copyright (c) 2019 Space Station 14 Contributors

    Permission is hereby granted, free of charge, to any person obtaining a copy
    of this software and associated documentation files (the "Software"), to deal
    in the Software without restriction, including without limitation the rights
    to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
    copies of the Software, and to permit persons to whom the Software is
    furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in all
    copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
    AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
    SOFTWARE.

### Notice (Zlib: Farseer Physics Engine, Box2D)

From the headers of `SharedPhysicsSystem.Solver.cs`, `SharedPhysicsSystem.Components.cs`, `CollisionManager.cs`, `Manifold.cs`, `ClipVertex.cs`, `ContactVelocityConstraint.cs`, `ContactPositionConstraint.cs`, `Vector4Helpers.cs`, `Transform.cs`. The Rust ports are modified versions.

    Farseer Physics Engine:
    Copyright (c) 2012 Ian Qvist

    Original source Box2D:
    Copyright (c) 2006-2011 Erin Catto http://www.box2d.org

    This software is provided 'as-is', without any express or implied
    warranty.  In no event will the authors be held liable for any damages
    arising from the use of this software.
    Permission is granted to anyone to use this software for any purpose,
    including commercial applications, and to alter it and redistribute it
    freely, subject to the following restrictions:
    1. The origin of this software must not be misrepresented; you must not
    claim that you wrote the original software. If you use this software
    in a product, an acknowledgment in the product documentation would be
    appreciated but is not required.
    2. Altered source versions must be plainly marked as such, and must not be
    misrepresented as being the original software.
    3. This notice may not be removed or altered from any source distribution.

### Notice (MIT: Box2D, Erin Catto)

From `SharedPhysicsSystem.Island.cs` and `CollisionManager.Polygons.cs`.

    MIT License

    Copyright (c) 2019 Erin Catto

    Permission is hereby granted, free of charge, to any person obtaining a copy
    of this software and associated documentation files (the "Software"), to deal
    in the Software without restriction, including without limitation the rights
    to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
    copies of the Software, and to permit persons to whom the Software is
    furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in all
    copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
    AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
    SOFTWARE.

### Adapted files

| Backend file | Upstream path | Adaptation |
|---|---|---|
| `backend/crates/crucible-physics/src/collision.rs` | `Robust.Shared/Physics/Collision/CollisionManager.PolygonCircle.cs`, `CollisionManager.Polygons.cs` (MIT Erin Catto), `CollisionManager.Circles.cs`, `CollisionManager.cs` (Zlib), `Manifold.cs` (Zlib), `ClipVertex.cs` (Zlib) | Rust port of polygon-circle, polygon-polygon and circle-circle manifolds and segment clipping |
| `backend/crates/crucible-physics/src/solver.rs` | `Robust.Shared/Physics/Systems/SharedPhysicsSystem.Solver.cs`, `Dynamics/Contacts/ContactVelocityConstraint.cs`, `Dynamics/Contacts/ContactPositionConstraint.cs`, `Vector4Helpers.cs`, `Transform.cs` (all Zlib) | Rust port of the Box2D v2 contact solver with a two-point block solver, excluding parallel execution and pooling |
| `backend/crates/crucible-physics/src/island.rs` | `Robust.Shared/Physics/Systems/SharedPhysicsSystem.Island.cs` (MIT Erin Catto) | Rust port of islands, integration, damping and sleep. Joints, gravity, parents and events are outside its scope. |
| `backend/crates/crucible-physics/src/body.rs` | `Robust.Shared/Physics/Systems/SharedPhysicsSystem.Components.cs` (Zlib) | Rust port of the behavior of `SetAwake`, `ResetDynamics`, `SetLinearVelocity`, and `SetAngularVelocity` |
| `backend/crates/crucible-physics/src/math.rs` | `Robust.Shared/Physics/Transform.cs` (Zlib) | Rust port of the operation order in `Transform.Mul` and `MulT` and the `Quaternion2D` rotation using `libm` |
| `backend/crates/crucible-physics/src/shape.rs` | `Robust.Shared/Physics/PhysicsConstants.cs` | Constants `LinearSlop`, `PolygonRadius`, `MaxPolygonVertices` |

## Space Station 14

- **Repository:** https://github.com/space-wizards/space-station-14
- **Version:** 52cf1558aa0f1e8125231a410c12fd090bbc235c
- **License:** MIT (`LICENSE.TXT`)
- **Provenance classification:** `mit` for all adapted files. See `backend/crates/crucible-physics/provenance/ss14-52cf1558.md` for the review using the conservative cutoff of 2019-03-13 (project provenance policy).

### Notice

    MIT License

    Copyright (c) 2017-2026 Space Wizards Federation

    Permission is hereby granted, free of charge, to any person obtaining a copy
    of this software and associated documentation files (the "Software"), to deal
    in the Software without restriction, including without limitation the rights
    to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
    copies of the Software, and to permit persons to whom the Software is
    furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in all
    copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
    AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
    SOFTWARE.

### Adapted files

| Backend file | Upstream path | Adaptation |
|---|---|---|
| `backend/crates/crucible-physics/src/mover.rs` | `Content.Shared/Movement/Systems/SharedMoverController.cs`, `Content.Shared/Movement/Systems/SharedMoverController.Input.cs`, `Content.Shared/Movement/Components/InputMoverComponent.cs`, `Content.Shared/Movement/Components/MovementSpeedModifierComponent.cs` | Rust port of movement on tiles with gravity in `HandleMobMovement`, `Friction`, and `Accelerate`, plus subtick input, movement component fields and their defaults |

## Lidgren.Network (Space Wizards fork)

- **Repository:** https://github.com/space-wizards/lidgren-network-gen3
- **Version:** `4a111ba2e392bc0adcf2b724999c40cbbaae4662` (submodule `Lidgren.Network/Lidgren.Network` RobustToolbox v294.0.3)
- **License:** MIT (project provenance policy). The notices are from the repository's `LICENSE` and the source file headers (`Copyright (c) 2010 Michael Lidgren`). Rust ports carry `modified: yes` in their headers.

### Notice from source file headers

    Copyright (c) 2010 Michael Lidgren

    Permission is hereby granted, free of charge, to any person obtaining a copy of this software
    and associated documentation files (the "Software"), to deal in the Software without
    restriction, including without limitation the rights to use, copy, modify, merge, publish,
    distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom
    the Software is furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in all copies or
    substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED,
    INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR
    PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE
    LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT,
    TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE
    USE OR OTHER DEALINGS IN THE SOFTWARE.

### Notice from the repository's `LICENSE`

    The MIT License (MIT)

    Copyright (c) 2015 lidgren
    Copyright (c) 2026 Space Station 14 Contributors

    Permission is hereby granted, free of charge, to any person obtaining a copy
    of this software and associated documentation files (the "Software"), to deal
    in the Software without restriction, including without limitation the rights
    to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
    copies of the Software, and to permit persons to whom the Software is
    furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in all
    copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
    AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
    SOFTWARE.

### Adapted files

Upstream paths are under `Lidgren.Network/` in the Lidgren repository.

| Backend file | Upstream path | Adaptation |
|---|---|---|
| `backend/compat/robust/crucible-robust-net/src/buffer.rs` | `NetBuffer.cs`, `NetBuffer.Read.cs`, `NetBuffer.Write.cs`, `NetBitWriter.cs` | Rust port of bit-level reads and writes, varint/zigzag, strings and alignment. Reports errors for reads beyond the buffer and invalid varint or UTF-8. |
| `backend/compat/robust/crucible-robust-net/src/protocol.rs` | `NetConstants.cs`, `NetMessageType.cs`, `NetDeliveryMethod.cs`, `NetUtility.cs`, `NetOutgoingMessage.cs` | Rust port of constants, types, delivery modes, relative sequence numbers and the five-byte header |
| `backend/compat/robust/crucible-robust-net/src/fragment.rs` | `NetFragmentationHelper.cs`, `NetPeer.Fragmentation.cs`, `NetPeer.ReceivedFragmentGroup.cs` | Rust port of fragment headers, sizes and bounded reassembly. Exceeding a limit produces an error that closes the connection. |
| `backend/compat/robust/crucible-robust-net/src/channels.rs` | `NetSenderChannelBase.cs`, `NetReliableSenderChannel.cs`, `NetUnreliableSenderChannel.cs`, `NetReliableOrderedReceiver.cs`, `NetReliableUnorderedReceiver.cs`, `NetUnreliableUnorderedReceiver.cs`, `NetBitVector.cs`, `NetOutgoingMessage.cs` | Rust port of senders with 64/128-packet windows and retransmissions, receivers, and message encoding |
| `backend/compat/robust/crucible-robust-net/src/connection.rs` | `NetConnection.cs`, `NetConnection.Handshake.cs`, `NetConnection.Latency.cs`, `NetConnectionStatus.cs` | Rust port of the handshake, ping/pong, timeouts, acknowledgments and datagram packing. Connection approval, MTU expansion and NAT are outside its scope. |
| `backend/compat/robust/crucible-robust-net/src/config.rs` | `NetPeerConfiguration.cs` | Rust port of a subset of options and defaults |
| `backend/compat/robust/crucible-robust-net/src/peer.rs` | `NetPeer.Internal.cs`, `NetPeer.Send.cs`, `NetPeer.Fragmentation.cs` | I/O-free Rust port of datagram parsing, connection admission with capacity, IP and rate limits, and sending with fragmentation |
