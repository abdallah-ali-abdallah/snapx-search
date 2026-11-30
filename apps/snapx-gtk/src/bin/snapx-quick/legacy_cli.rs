//! The retired Python entry point's useful command-line controls, shared with the Rust launcher.

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Command {
    Toggle,
    Background,
    History,
    Search(String),
    Clipboard,
    Settings,
    Quit,
    Onboarding,
    SetupShortcut,
    Status,
}

pub(super) fn parse(args: &[String]) -> Result<Command, String> {
    let mut command = Command::Toggle;
    let mut explicit = false;
    let mut index = 0;
    while let Some(argument) = args.get(index) {
        if argument == "--json" && matches!(command, Command::Status) {
            index += 1;
            continue;
        }
        let next = match argument.as_str() {
            "--toggle" => Command::Toggle,
            "background" | "--background" => Command::Background,
            "history" => Command::History,
            "--clipboard" | "clipboard" => Command::Clipboard,
            "--settings" => Command::Settings,
            "--quit" => Command::Quit,
            "--onboarding" => Command::Onboarding,
            "--setup-shortcut" => Command::SetupShortcut,
            "--status" => Command::Status,
            "--search" => {
                index += 1;
                Command::Search(args.get(index).ok_or("--search needs a query")?.clone())
            }
            value if value.starts_with("--search=") => Command::Search(value[9..].to_owned()),
            _ => return Err(format!("Unknown argument {argument}. Use --toggle, --search QUERY, --clipboard, --settings, --background, --quit, --onboarding, --setup-shortcut, --status, or history.")),
        };
        if explicit {
            return Err("Choose one launcher command at a time".into());
        }
        command = next;
        explicit = true;
        index += 1;
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn args(values: &[&str]) -> Vec<String> { values.iter().map(|value| value.to_string()).collect() }

    #[test]
    fn existing_launcher_and_legacy_entry_points_have_explicit_commands() {
        assert_eq!(parse(&[]).unwrap(), Command::Toggle);
        for (input, command) in [("--toggle", Command::Toggle), ("background", Command::Background),
            ("--background", Command::Background), ("history", Command::History),
            ("--clipboard", Command::Clipboard), ("clipboard", Command::Clipboard),
            ("--settings", Command::Settings), ("--quit", Command::Quit), ("--onboarding", Command::Onboarding),
            ("--setup-shortcut", Command::SetupShortcut), ("--status", Command::Status)] {
            assert_eq!(parse(&args(&[input])).unwrap(), command);
        }
        assert_eq!(parse(&args(&["--status", "--json"])).unwrap(), Command::Status);
    }

    #[test]
    fn searches_preserve_unicode_spaces_and_literal_shell_text() {
        for query in ["", "كتاب عربي", "two words", "$(touch /tmp/not-executed); |", "--settings"] {
            assert_eq!(parse(&args(&["--search", query])).unwrap(), Command::Search(query.into()));
            assert_eq!(parse(&args(&[&format!("--search={query}")])).unwrap(), Command::Search(query.into()));
        }
    }

    #[test]
    fn incomplete_unknown_and_conflicting_commands_fail_without_side_effects() {
        for input in [vec!["--search"], vec!["--unknown"], vec!["--settings", "--quit"], vec!["history", "extra"]] {
            assert!(parse(&args(&input)).is_err(), "{input:?}");
        }
    }
}
