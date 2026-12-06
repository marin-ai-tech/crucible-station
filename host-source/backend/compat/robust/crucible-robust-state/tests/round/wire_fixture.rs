//! Shared virtual Lidgren stand and wire helpers for both Station runtimes.

use std::time::{Duration, Instant};

use crucible_ecs::EntityUid;
use crucible_ext::ServerRuntime;
use crucible_loop::RoundPhase;
use crucible_map::Transform;
use crucible_players::Players;
use crucible_robust_content::key_function;
use crucible_robust_net::{NetBuffer, NetDeliveryMethod};
use crucible_robust_state::RobustServer;
use crucible_robust_state::client_value::{ClientValue, ValueBuilder};
use crucible_robust_state::lobby::{self, read_entity_event, type_name};
use crucible_schema::{Codec, Schema, WireValue};
use serde_json::{Value, json};

use super::common::Client;

pub(super) struct Stand {
    pub(super) runtime: ServerRuntime,
    pub(super) server: RobustServer,
    /// Ticks in real time (30 per second), not once per iteration: for scenarios with a network delay.
    pub(super) paced: bool,
    pub(super) last_tick: Instant,
}

impl Stand {
    pub(super) fn attach(runtime: ServerRuntime, server: RobustServer) -> Self {
        Self {
            runtime,
            server,
            paced: false,
            last_tick: Instant::now(),
        }
    }

    /// Server tick and adapter iteration (in `paced` mode a tick happens at most 30 times per second).
    pub(super) fn step(&mut self) {
        if !self.paced || self.last_tick.elapsed() >= Duration::from_millis(33) {
            self.last_tick = Instant::now();
            self.runtime.tick();
        }
        let (world, rounds) = self.runtime.world_and_rounds();
        self.server.pump_round(world, rounds);
    }

    /// Run the server and clients until the condition holds (for at most 20 s), one tick per iteration.
    pub(super) fn run_until(
        &mut self,
        clients: &mut [&mut Client],
        done: impl FnMut(&Stand, &[&mut Client]) -> bool,
    ) -> bool {
        self.run_until_by(clients, Self::step, done)
    }

    pub(super) fn run_until_by(
        &mut self,
        clients: &mut [&mut Client],
        update: fn(&mut Self),
        mut done: impl FnMut(&Stand, &[&mut Client]) -> bool,
    ) -> bool {
        let start = Instant::now();
        loop {
            for c in clients.iter_mut() {
                c.pump();
            }
            update(self);
            for c in clients.iter_mut() {
                c.pump();
            }
            if done(self, clients) {
                return true;
            }
            if start.elapsed() > Duration::from_secs(20) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    pub(super) fn ticks(&mut self, clients: &mut [&mut Client], n: u32) {
        for _ in 0..n {
            for c in clients.iter_mut() {
                c.pump();
            }
            self.step();
            std::thread::sleep(Duration::from_millis(1));
        }
        for _ in 0..20 {
            for c in clients.iter_mut() {
                c.pump();
            }
            self.pump_only();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Adapter iterations without server ticks.
    #[cfg(test)]
    pub(super) fn idle(&mut self, clients: &mut [&mut Client], n: u32) {
        for _ in 0..n {
            for c in clients.iter_mut() {
                c.pump();
            }
            self.pump_only();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    pub(super) fn pump_only(&mut self) {
        let (world, rounds) = self.runtime.world_and_rounds();
        self.server.pump_round(world, rounds);
    }

    /// Connect a client up to RunLevel `Connected` (ticks are running).
    pub(super) fn join(&mut self, name: &str) -> Client {
        let mut client = Client::connect(self.server.local_addr());
        assert!(
            self.run_until(&mut [&mut client], |_, c| c[0].connected),
            "Lidgren connection"
        );
        client.login(name);
        assert!(
            self.run_until(&mut [&mut client], |_, c| c[0].run_level_connected()),
            "RunLevel Connected: {:?}",
            client.disconnected
        );
        client
    }

    pub(super) fn phase(&self) -> RoundPhase {
        self.runtime.rounds().phase()
    }

    pub(super) fn user(&self, name: &str) -> crucible_players::NetUserId {
        self.runtime
            .world()
            .resource::<Players>()
            .unwrap()
            .sessions()
            .find(|s| s.name() == name)
            .unwrap()
            .user()
            .clone()
    }

    pub(super) fn entity_of(&self, name: &str) -> Option<EntityUid> {
        self.runtime
            .world()
            .resource::<Players>()?
            .session(&self.user(name))?
            .entity()
    }
}

pub(super) fn schema() -> &'static Schema {
    Schema::client().unwrap()
}

pub(super) fn decode(body: &[u8]) -> WireValue {
    Codec::new(schema())
        .decode_direct("Robust.Shared.GameStates.GameState", body)
        .unwrap()
}

pub(super) fn fields(v: &WireValue) -> &[WireValue] {
    match v {
        WireValue::Fields(f) => f,
        WireValue::Tagged(_, b) => fields(b),
        other => panic!("expected fields: {other:?}"),
    }
}

pub(super) fn seq(v: &WireValue) -> &[WireValue] {
    match v {
        WireValue::Sequence(Some(s)) => s,
        WireValue::Sequence(None) => &[],
        other => panic!("expected a sequence: {other:?}"),
    }
}

pub(super) fn zigzag(v: &WireValue) -> i64 {
    match v {
        WireValue::Number(n) => ((n >> 1) as i64) ^ -((n & 1) as i64),
        WireValue::Fields(f) => zigzag(&f[0]),
        other => panic!("number: {other:?}"),
    }
}

pub(super) fn number(v: &WireValue) -> u64 {
    match v {
        WireValue::Number(n) => *n,
        WireValue::Fields(f) => number(&f[0]),
        WireValue::Bytes(b) if b.len() == 1 => u64::from(b[0]),
        other => panic!("number: {other:?}"),
    }
}

pub(super) fn text(v: &WireValue) -> Option<String> {
    match v {
        WireValue::Null => None,
        WireValue::Tagged(_, b) => text(b),
        WireValue::String {
            tag: 1,
            inline: Some(b),
        } => match b.as_ref() {
            WireValue::String {
                inline: Some(bytes),
                ..
            } => match bytes.as_ref() {
                WireValue::Bytes(b) => Some(String::from_utf8(b.clone()).unwrap()),
                _ => None,
            },
            _ => Some(String::new()),
        },
        WireValue::String {
            tag: 1,
            inline: None,
        } => Some(String::new()),
        _ => None,
    }
}

/// Entity in a state: network ID and changes (component NetID, tick, state).
pub(super) struct Ent {
    pub(super) net: i64,
    pub(super) changes: Vec<(u16, u64, WireValue)>,
}

pub(super) fn entities(state: &WireValue) -> Vec<Ent> {
    seq(&fields(state)[1])
        .iter()
        .map(|e| {
            let f = fields(e);
            Ent {
                net: zigzag(&f[3]),
                changes: seq(&f[0])
                    .iter()
                    .map(|c| {
                        let c = fields(c);
                        (number(&c[1]) as u16, number(&c[0]), c[2].clone())
                    })
                    .collect(),
            }
        })
        .collect()
}

pub(super) fn net_id(name: &str) -> u16 {
    schema().component_net_id(name).unwrap()
}

/// Lobby events received by the client: (SourceTick, type name, body).
pub(super) fn events(client: &Client) -> Vec<(u32, String, WireValue)> {
    client
        .messages(42)
        .into_iter()
        .map(|mut d| {
            let (tick, v) = read_entity_event(&mut d, schema()).unwrap();
            let WireValue::Tagged(id, body) = v else {
                panic!("root with an ID")
            };
            let name = type_name(id).unwrap();
            (tick, name.rsplit('.').next().unwrap().to_owned(), *body)
        })
        .collect()
}

pub(super) fn has_event(client: &Client, name: &str) -> bool {
    events(client).iter().any(|(_, n, _)| n == name)
}

pub(super) fn command(client: &mut Client, line: &str) {
    client.send(lobby::con_cmd(line), NetDeliveryMethod::ReliableUnordered);
}

pub(super) fn chats(client: &Client) -> Vec<WireValue> {
    client
        .messages(62)
        .into_iter()
        .map(|mut d| lobby::read_chat(&mut d, schema()).unwrap())
        .collect()
}

pub(super) fn start_round(stand: &mut Stand, clients: &mut [&mut Client]) {
    stand.runtime.rounds_mut().request_start();
    assert!(stand.run_until(clients, |s, _| s.phase() == RoundPhase::InRound));
}

pub(super) fn collection(value: &WireValue) -> &[WireValue] {
    match value {
        WireValue::Tagged(_, body) => collection(body),
        _ => seq(value),
    }
}

pub(super) fn character_info_request(client: &mut Client, tick: u32, body: u32) {
    let mut payload = NetBuffer::new();
    payload.write_var_u32(2742);
    payload.write_var_i32(body as i32);
    send_entity_request(client, tick, 0, payload.data());
}

pub(super) fn character_info_responses(client: &Client) -> Vec<WireValue> {
    events(client)
        .into_iter()
        .filter_map(|(_, name, body)| (name == "CharacterInfoEvent").then_some(body))
        .collect()
}

/// Client `MsgEntity` with `FullInputCmdMessage` (the root ID by type name in the schema, the function by the
/// `KeyFunctionId` table): `SourceTick` = `Tick`, `Sequence` = `InputSequence`, as in an SS14 client.
pub(super) fn input_message(
    tick: u32,
    sequence: u32,
    function: &str,
    down: bool,
    target: u32,
) -> crucible_robust_net::NetBuffer {
    let key = (0..1000)
        .find(|i| key_function(*i) == Some(function))
        .expect("function in the KeyFunctionId table") as i64;
    let name = "Robust.Shared.Input.FullInputCmdMessage";
    let value = ClientValue::typed(
        name,
        ClientValue::Struct(vec![
            ("InputFunctionId", ClientValue::Int(key)),
            ("InputSequence", ClientValue::UInt(sequence.into())),
            ("SubTick", ClientValue::UInt(0)),
            ("Tick", ClientValue::UInt(tick.into())),
            ("State", ClientValue::UInt(u64::from(down))),
            ("Uid", ClientValue::Int(target.into())),
        ]),
    );
    let wire = ValueBuilder::new(schema()).object(name, &value).unwrap();
    let blob = Codec::new(schema()).encode_root(&wire).unwrap();
    let mut data = crucible_robust_net::NetBuffer::new();
    data.write_u8(42);
    data.write_u8(1);
    data.write_u32(tick);
    data.write_u32(sequence);
    data.write_var_i32(blob.len() as i32);
    data.write_bytes(&blob);
    data
}

pub(super) fn send_move(
    stand: &Stand,
    client: &mut Client,
    sequence: u32,
    function: &str,
    down: bool,
    target: u32,
) {
    let tick = stand.runtime.world().current_tick().0;
    client.send(
        input_message(tick, sequence, function, down, target),
        NetDeliveryMethod::ReliableOrdered,
    );
}

/// `LastProcessedInput` of the client's last state.
pub(super) fn last_input(client: &Client) -> u64 {
    client
        .states
        .last()
        .map_or(0, |s| number(&fields(&decode(&s.body))[4]))
}

pub(super) fn send_entity_request(client: &mut Client, tick: u32, sequence: u32, body: &[u8]) {
    let mut data = NetBuffer::new();
    data.write_u8(42);
    data.write_u8(1);
    data.write_u32(tick);
    data.write_u32(sequence);
    data.write_var_i32(body.len() as i32);
    data.write_bytes(body);
    client.send(data, NetDeliveryMethod::ReliableOrdered);
}

pub(super) fn last_machine_component(
    client: &Client,
    machine: u32,
    component: u16,
) -> Option<WireValue> {
    client.states.iter().rev().find_map(|frame| {
        entities(&decode(&frame.body))
            .into_iter()
            .find(|entity| entity.net == i64::from(machine))?
            .changes
            .into_iter()
            .find_map(|(id, _, value)| (id == component).then_some(value))
    })
}

/// Communications console window button: `BoundUIWrapMessage` with a message `kind` without fields.
pub(super) fn shuttle_message(kind: &str, tick: u32, console: u32) -> NetBuffer {
    console_message(kind, tick, console, vec![])
}

pub(super) fn console_message(
    kind: &str,
    tick: u32,
    console: u32,
    fields: Vec<(&'static str, ClientValue)>,
) -> NetBuffer {
    const WRAP: &str = "Robust.Shared.GameObjects.BoundUIWrapMessage";
    use ClientValue as V;
    let action = V::typed(kind, V::Struct(fields));
    let value = V::Struct(vec![
        ("Entity", V::Int(console.into())),
        ("Message", action),
        (
            "UiKey",
            V::typed(
                "Content.Shared.Communications.CommunicationsConsoleUiKey",
                V::UInt(0),
            ),
        ),
    ]);
    let wire = ValueBuilder::new(schema()).object(WRAP, &value).unwrap();
    let body = Codec::new(schema()).encode_root(&wire).unwrap();
    let mut data = NetBuffer::new();
    data.write_u8(42);
    data.write_u8(1);
    data.write_u32(tick);
    data.write_u32(0);
    data.write_var_i32(body.len() as i32);
    data.write_bytes(&body);
    data
}

pub(super) fn evacuation_ui(client: &Client, console: u32) -> Option<WireValue> {
    let ui = last_machine_component(client, console, net_id("UserInterface"))?;
    let entry = collection(&fields(&ui)[2]).first()?;
    match &fields(entry)[1] {
        WireValue::Tagged(2606, body) => Some(body.as_ref().clone()),
        _ => None,
    }
}

pub(super) fn comms_lines(client: &Client, raw: &str) -> Vec<WireValue> {
    chats(client)
        .into_iter()
        .filter(|line| text(&fields(line)[4]).as_deref() == Some(raw))
        .collect()
}

pub(super) fn assert_comms_line(
    client: &Client,
    raw: &str,
    channel: u64,
    sender: i64,
    wrapped_part: &str,
) {
    let lines = comms_lines(client, raw);
    assert_eq!(lines.len(), 1, "{raw}: {lines:?}");
    let line = fields(&lines[0]);
    assert_eq!(line[0], WireValue::Null);
    assert_eq!(number(&line[2]), channel);
    assert_eq!(number(&line[3]), 0, "HideChat");
    assert_eq!(zigzag(&line[6]), sender);
    let wrapped = text(&line[8]).unwrap();
    assert!(wrapped.contains(wrapped_part), "{wrapped}");
    if channel != lobby::CHANNEL_OOC {
        assert_eq!(line[7], WireValue::Null, "SenderKey");
    }
}

pub(super) fn tick(stand: &Stand) -> u32 {
    stand.runtime.world().current_tick().0
}

pub(super) fn approach(
    stand: &mut Stand,
    client: &mut Client,
    other: &mut Client,
    body: EntityUid,
) -> Value {
    let position = |stand: &Stand| {
        stand
            .runtime
            .world()
            .get::<Transform>(body)
            .unwrap()
            .world_position()
    };
    let started = position(stand);
    let press = tick(stand);
    send_move(stand, client, 1, "MoveLeft", true, 0);
    assert!(stand.run_until(&mut [client, other], |state, _| position(state).x <= 13.0));
    let release = tick(stand);
    send_move(stand, client, 2, "MoveLeft", false, 0);
    assert!(stand.run_until(&mut [client, other], |_, c| last_input(c[0]) == 2));
    stand.ticks(&mut [client, other], 5);
    let settled = position(stand);
    assert!(started.x > settled.x);
    json!({"down_tick": press, "up_tick": release, "down_sequence": 1, "up_sequence": 2,
        "start": [started.x, started.y], "settled": [settled.x, settled.y]})
}

pub(super) const LINE: &str = "Red alert declared for the station.";

pub(super) fn alert_confirmation(tick: u32, console: u32, level: &str) -> NetBuffer {
    console_message(
        "Content.Shared.Communications.CommunicationsConsoleSelectAlertLevelMessage",
        tick,
        console,
        vec![(
            "Level",
            ClientValue::Struct(vec![("Id", ClientValue::Str(level.to_owned()))]),
        )],
    )
}

pub(super) fn alert_level(client: &Client, station: u32) -> Option<(String, Vec<String>, bool)> {
    let alert = last_machine_component(client, station, net_id("AlertLevel"))?;
    let alert = fields(&alert);
    let WireValue::Tagged(_, available) = &alert[0] else {
        return None;
    };
    let levels = seq(available)
        .iter()
        .map(|level| text(&fields(level)[0]))
        .collect::<Option<Vec<_>>>()?;
    Some((text(&fields(&alert[1])[0])?, levels, number(&alert[4]) != 0))
}

pub(super) fn latest_event(client: &Client, name: &str) -> Option<WireValue> {
    events(client)
        .into_iter()
        .rev()
        .find_map(|(_, kind, body)| (kind == name).then_some(body))
}

pub(super) fn shuttle_call(tick: u32, console: u32) -> NetBuffer {
    shuttle_message(
        "Content.Shared.Communications.CommunicationsConsoleCallEmergencyShuttleMessage",
        tick,
        console,
    )
}

pub(super) fn console_announcement(tick: u32, console: u32, line: &str) -> NetBuffer {
    console_message(
        "Content.Shared.Communications.CommunicationsConsoleAnnounceMessage",
        tick,
        console,
        vec![("Message", ClientValue::Str(line.to_owned()))],
    )
}
