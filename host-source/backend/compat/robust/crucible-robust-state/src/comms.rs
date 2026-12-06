//! Adapter for game messages. Fields and presentation were checked against the Comms captures on Empty.

use crucible_comms::{
    CommsReject, CommsRequest, MessageAuthor, MessageKind, SpeechMode, capture_address, enqueue,
    is_configured, is_current_address,
};
use crucible_ecs::{NetEntity, World};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_players::{ConnectionId, NetUserId, Players, SessionStatus};
use crucible_robust_content::CommandCall;

use crate::lobby::{ChatLine, escape_markup};

const LOCAL: u64 = 1;
const WHISPER: u64 = 2;
const RADIO: u64 = 16;
const EMOTE: u64 = 512;
const COMMON: &str = "Common";
const COMMON_COLOR: &str = "#2CDB2CFF";

/// Radio prefixes in the `say` string and the neutral `commsChannel` channels that the
/// Station announces. `;` is the common channel, `:<code>` is a department channel.
const RADIO_PREFIXES: [(&str, &str); 7] = [
    (";", COMMON),
    (":e", "Engineering"),
    (":c", "Command"),
    (":m", "Medical"),
    (":u", "Supply"),
    (":s", "Security"),
    (":v", "Service"),
];

// In the schema, Color is serialized by the fields A, B, G, R. The announcement values
// were measured on the pinned SS14.
pub(crate) const ANNOUNCEMENT_COLOR: [f32; 4] = [1.0, 0.843_137_26, 0.0, 1.0];

/// The context is saved when a console command is accepted, before any wait for a server tick.
pub(crate) fn queue_command(
    world: &mut World,
    user: &NetUserId,
    connection: ConnectionId,
    call: &CommandCall,
) -> Option<Result<(), String>> {
    if !is_configured(world) || !matches!(call.command.name, "say" | "whisper" | "me") {
        return None;
    }
    if !world
        .resource::<Players>()
        .and_then(|players| players.session(user))
        .is_some_and(|session| {
            session.connection() == connection
                && matches!(
                    session.status(),
                    SessionStatus::Connected | SessionStatus::InGame
                )
        })
    {
        return Some(Ok(()));
    }
    if world
        .resource::<CurrentRoundPhase>()
        .is_none_or(|phase| phase.phase != RoundPhase::InRound)
    {
        return Some(Err(rejection_message(CommsReject::NotInRound).to_owned()));
    }
    let Some(source) = capture_address(world, user, connection) else {
        return Some(Err(rejection_message(CommsReject::NoBody).to_owned()));
    };
    let text = call.args.join(" ");
    let (mode, text) = match speech_command(call.command.name, &text) {
        Ok(speech) => speech,
        Err(error) => return Some(Err(error.to_owned())),
    };
    let request = CommsRequest {
        source: source.clone(),
        mode,
        text: text.to_owned(),
    };
    Some(match enqueue(world, request) {
        Ok(()) => Ok(()),
        Err(error) if is_current_address(world, &source) => Err(rejection_message(error).into()),
        Err(_) => Ok(()),
    })
}

fn speech_command<'a>(command: &str, text: &'a str) -> Result<(SpeechMode, &'a str), &'static str> {
    match command {
        "whisper" => Ok((SpeechMode::Whisper, text)),
        "me" => Ok((SpeechMode::Emote, text)),
        "say" => {
            let text = text.trim_start();
            if let Some((channel, message)) = RADIO_PREFIXES
                .iter()
                .find_map(|(prefix, channel)| Some((*channel, text.strip_prefix(prefix)?)))
            {
                Ok((SpeechMode::Channel(channel.into()), message))
            } else if text.starts_with(':') {
                Err("Unknown radio channel.")
            } else {
                Ok((SpeechMode::Say, text))
            }
        }
        _ => Err("Unknown speech mode."),
    }
}

pub(crate) fn rejection_message(reason: CommsReject) -> &'static str {
    match reason {
        CommsReject::Unavailable => "In-character chat is unavailable.",
        CommsReject::NotInRound => "In-character chat is only available during a round.",
        CommsReject::NoBody => "In-character chat requires a controlled character.",
        CommsReject::Stale => "This chat request has expired.",
        CommsReject::Forbidden => "You cannot use this chat mode or radio channel.",
        CommsReject::Empty => "Enter a message.",
        CommsReject::TooLong => "Your message exceeds the character limit.",
        CommsReject::RateLimited => "You are sending messages too quickly.",
        CommsReject::QueueFull => "The chat queue is full. Try again shortly.",
        CommsReject::UnknownChannel => "Unknown radio channel.",
        CommsReject::NoRoute => "There is no working route for this radio channel.",
    }
}

pub(crate) struct ProjectedChat {
    pub line: ChatLine,
    pub sender: Option<NetEntity>,
    pub color: Option<[f32; 4]>,
}

/// Client chat line for a delivery that the comms module has already addressed. The Common channel or a
/// department channel is shown the same way: the adapter does not filter the recipients again.
pub(crate) fn project(
    world: &World,
    kind: &MessageKind,
    author: &MessageAuthor,
    text: &str,
) -> ProjectedChat {
    let (name, body) = match author {
        MessageAuthor::Player { body, name, .. } => (&**name, world.net_entity(*body)),
        MessageAuthor::Server { label } => (&**label, None),
        MessageAuthor::ConsoleAnnouncement(author) => {
            let name = escape_markup(&author.name);
            let role = escape_markup(&author.role);
            let text_escaped = escape_markup(text);
            return ProjectedChat {
                line: ChatLine {
                    channel: RADIO,
                    message: text.to_owned(),
                    wrapped: format!(
                        "[font size=14][bold]Communications Console Announcement:[/bold][/font]\
                         [font size=12]\n{text_escaped}[bold]\nSent by {name} ({role})[/bold][/font]"
                    ),
                    sender_key: None,
                },
                sender: Some(author.console),
                color: Some(ANNOUNCEMENT_COLOR),
            };
        }
    };
    let escaped_name = escape_markup(name);
    let escaped_text = escape_markup(text);
    let (channel, sender, color, wrapped) = match kind {
        MessageKind::Say => (
            LOCAL,
            body,
            None,
            format!(
                "[BubbleHeader][bold][Name]{}[/Name][/bold][/BubbleHeader] says, \
                 [font=Default size=12]“[BubbleContent]{escaped_text}[/BubbleContent]”[/font]",
                linked_name(name, body, None)
            ),
        ),
        MessageKind::Whisper => (
            WHISPER,
            body,
            None,
            format!(
                "[font size=11][italic][BubbleHeader][Name]{escaped_name}[/Name][/BubbleHeader] \
                 whispers,“[BubbleContent]{escaped_text}[/BubbleContent]”[/italic][/font]"
            ),
        ),
        MessageKind::Emote => (
            EMOTE,
            body,
            None,
            format!("[italic]{escaped_name} {escaped_text}[/italic]"),
        ),
        MessageKind::Channel(channel) => (
            RADIO,
            None,
            None,
            radio_line(channel, name, body, &escaped_text),
        ),
        MessageKind::Announcement => (
            RADIO,
            None,
            Some(ANNOUNCEMENT_COLOR),
            format!(
                "[font size=14][bold]{escaped_name} Announcement:[/font]\
                 [font size=12]\n{escaped_text}[/bold][/font]"
            ),
        ),
    };
    ProjectedChat {
        line: ChatLine {
            channel,
            message: text.to_owned(),
            wrapped,
            sender_key: None,
        },
        sender,
        color,
    }
}

/// Radio line of any channel. The client receives it in the `Radio` channel (16) and tells the channels apart by
/// the label `\[<channel>\]` at the start of the line. Only Common has a measured color. A line from another
/// channel goes without `[color]`, and the client chooses the color.
fn radio_line(channel: &str, name: &str, body: Option<NetEntity>, escaped_text: &str) -> String {
    let color = (channel == COMMON).then_some(COMMON_COLOR);
    let line = format!(
        "\\[{}\\] [bold]{}[/bold] says, [font=Default size=12]“{escaped_text}”[/font]",
        escape_markup(channel),
        linked_name(name, body, color)
    );
    match color {
        Some(color) => format!("[color={color}]{line}[/color]"),
        None => line,
    }
}

fn linked_name(name: &str, body: Option<NetEntity>, color: Option<&str>) -> String {
    if let Some(body) = body
        && !name.contains(['"', '\\', '[', ']'])
    {
        let tint = color.map_or_else(
            || "entitynamecolor=\"true\"".to_owned(),
            |color| format!("color=\"{color}\""),
        );
        return format!("[textlink=\"{name}\" entity=\"{}\" {tint}]", body.raw());
    }
    escape_markup(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radio_prefixes_do_not_fall_back_to_local_speech() {
        assert_eq!(
            speech_command("say", "; common"),
            Ok((SpeechMode::Channel("Common".into()), " common"))
        );
        assert_eq!(
            speech_command("say", ":eabsent"),
            Ok((SpeechMode::Channel("Engineering".into()), "absent"))
        );
        assert_eq!(
            speech_command("say", ":x hidden"),
            Err("Unknown radio channel.")
        );
    }

    /// Scenario: "Department channel prefixes": `:c`, `:m`, `:u`, `:s` and `:v` select the
    /// Command, Medical, Supply, Security and Service channels; `;` and `:e` work as before.
    #[test]
    fn department_prefixes_select_the_declared_channels() {
        for (line, channel) in [
            (";all", "Common"),
            (":eall", "Engineering"),
            (":c all", "Command"),
            (":mall", "Medical"),
            (":uall", "Supply"),
            (":sall", "Security"),
            ("  :vall", "Service"),
        ] {
            let (mode, text) = speech_command("say", line).unwrap();
            assert_eq!(mode, SpeechMode::Channel(channel.into()), "{line}");
            assert_eq!(text.trim_start(), "all", "{line}");
        }
        assert_eq!(
            speech_command("say", ":M upper"),
            Err("Unknown radio channel.")
        );
        assert_eq!(
            speech_command("say", "plain"),
            Ok((SpeechMode::Say, "plain"))
        );
    }

    /// Scenario: "Department channel in the client chat": a Medical line arrives in the Radio channel with
    /// the label of its own channel, without the Common color and without the sender entity; Common is unchanged.
    #[test]
    fn department_channel_projects_to_a_labelled_radio_line() {
        let world = World::new();
        let author = MessageAuthor::Server {
            label: "Doctor [A]".into(),
        };
        let medical = project(
            &world,
            &MessageKind::Channel("Medical".into()),
            &author,
            "a [b]",
        );
        assert_eq!(medical.line.channel, RADIO);
        assert_eq!(medical.sender, None);
        assert_eq!(medical.color, None);
        assert_eq!(medical.line.message, "a [b]");
        assert_eq!(
            medical.line.wrapped,
            "\\[Medical\\] [bold]Doctor \\[A][/bold] says, \
             [font=Default size=12]“a \\[b]”[/font]"
        );
        let common = project(&world, &MessageKind::Channel("Common".into()), &author, "x");
        assert_eq!(common.line.channel, RADIO);
        assert_eq!(
            common.line.wrapped,
            "[color=#2CDB2CFF]\\[Common\\] [bold]Doctor \\[A][/bold] says, \
             [font=Default size=12]“x”[/font][/color]"
        );
    }
}
