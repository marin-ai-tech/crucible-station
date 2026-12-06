//! One table used both to announce commands to the client and to check incoming commands (§14.3).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command {
    pub name: &'static str,
    pub description: &'static str,
    pub help: &'static str,
}

pub const COMMANDS: &[Command] = &[
    Command {
        name: "roleconsent",
        description: "Choose whether to volunteer for a hidden role next round",
        help: "roleconsent <true|false>",
    },
    Command {
        name: "toggleready",
        description: "Toggle lobby ready status",
        help: "toggleready <True|False>",
    },
    Command {
        name: "joingame",
        description: "Join the round",
        help: "joingame <job> <station>",
    },
    Command {
        name: "observe",
        description: "Enter the round as an observer",
        help: "observe",
    },
    Command {
        name: "ooc",
        description: "Out of character chat",
        help: "ooc <message>",
    },
    Command {
        name: "say",
        description: "Speak in character",
        help: "say <message>",
    },
    Command {
        name: "whisper",
        description: "Whisper in character",
        help: "whisper <message>",
    },
    Command {
        name: "me",
        description: "Describe an emote",
        help: "me <message>",
    },
    Command {
        name: "looc",
        description: "Local out of character chat (not supported yet)",
        help: "looc <message>",
    },
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandCall {
    pub command: Command,
    pub args: Vec<String>,
}

/// Connects the lobby and chat handlers through a single entry point.
pub trait CommandExecutor {
    fn execute(&mut self, call: CommandCall) -> Result<(), String>;
}

pub fn dispatch_command(text: &str, executor: &mut impl CommandExecutor) -> Result<(), String> {
    let words = parse_command_line(text)?;
    let Some(name) = words.first() else {
        return Err("Empty command".into());
    };
    let command = COMMANDS
        .iter()
        .find(|command| command.name == name)
        .ok_or_else(|| format!("Unknown command: '{name}'"))?;
    executor.execute(CommandCall {
        command: *command,
        args: words[1..].to_vec(),
    })
}

/// Space U+0020, quotes and escaping as in §14.3.
pub fn parse_command_line(text: &str) -> Result<Vec<String>, String> {
    let mut result = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut present = false;
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                quoted = !quoted;
                present = true;
            }
            '\\' => {
                word.push(chars.next().unwrap_or('\\'));
                present = true;
            }
            ' ' if !quoted => {
                if present {
                    result.push(std::mem::take(&mut word));
                    present = false;
                }
            }
            _ => {
                word.push(ch);
                present = true;
            }
        }
    }
    if quoted {
        return Err("Unclosed quote".into());
    }
    if present {
        result.push(word);
    }
    Ok(result)
}
