//! Foreground OpenSSH destination detection using local process metadata.

use std::io::Read;
use std::path::PathBuf;

pub(super) fn target(foreground_group: u32) -> Option<String> {
    const MAX_COMMAND_LINE: usize = 64 * 1024;
    let process = PathBuf::from("/proc").join(foreground_group.to_string());
    let executable = std::fs::read_link(process.join("exe")).ok()?;
    if executable.file_name()? != "ssh" {
        return None;
    }
    let mut command_line = Vec::new();
    std::fs::File::open(process.join("cmdline"))
        .ok()?
        .take((MAX_COMMAND_LINE + 1) as u64)
        .read_to_end(&mut command_line)
        .ok()?;
    if command_line.len() > MAX_COMMAND_LINE {
        return None;
    }
    let arguments = command_line
        .strip_suffix(&[0])?
        .split(|byte| *byte == 0)
        .map(String::from_utf8_lossy)
        .collect::<Vec<_>>();
    parse_ssh_target(arguments.iter().map(|arg| arg.as_ref()))
}

fn parse_ssh_target<'a>(mut arguments: impl Iterator<Item = &'a str>) -> Option<String> {
    arguments.next()?; // argv[0]
    let mut destination = None;
    while let Some(argument) = arguments.next() {
        if argument == "--" {
            break;
        }
        if !argument.starts_with('-') || argument == "-" {
            if destination.is_none() {
                destination = Some(argument);
                continue;
            }
            break;
        }
        if argument.starts_with("--") {
            return None;
        }
        let options = argument.strip_prefix('-')?;
        for (offset, option) in options.char_indices() {
            if matches!(option, 'G' | 'Q' | 'V' | 'O') {
                return None;
            }
            if matches!(
                option,
                'B' | 'b'
                    | 'c'
                    | 'D'
                    | 'E'
                    | 'e'
                    | 'F'
                    | 'I'
                    | 'i'
                    | 'J'
                    | 'L'
                    | 'l'
                    | 'm'
                    | 'o'
                    | 'P'
                    | 'p'
                    | 'R'
                    | 'S'
                    | 'W'
                    | 'w'
            ) {
                if offset + option.len_utf8() == options.len() {
                    arguments.next()?;
                }
                break;
            }
            if !matches!(
                option,
                '4' | '6'
                    | 'A'
                    | 'a'
                    | 'C'
                    | 'f'
                    | 'g'
                    | 'K'
                    | 'k'
                    | 'M'
                    | 'N'
                    | 'n'
                    | 'q'
                    | 's'
                    | 'T'
                    | 't'
                    | 'v'
                    | 'X'
                    | 'x'
                    | 'Y'
                    | 'y'
            ) {
                return None;
            }
        }
    }
    normalize_ssh_host(destination.or_else(|| arguments.next())?)
}

fn normalize_ssh_host(destination: &str) -> Option<String> {
    if destination.is_empty() || destination.starts_with('-') {
        return None;
    }
    let uri = destination.strip_prefix("ssh://");
    let destination = uri.unwrap_or(destination);
    let destination = destination
        .rsplit_once('@')
        .map_or(destination, |(_, host)| host);
    let host = if let Some(bracketed) = destination.strip_prefix('[') {
        bracketed.split_once(']')?.0
    } else if uri.is_some() {
        destination.split(':').next().unwrap_or(destination)
    } else {
        destination
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

#[cfg(test)]
mod ssh_target_tests {
    fn parse_ssh_target(arguments: &[&str]) -> Option<String> {
        super::parse_ssh_target(arguments.iter().copied())
    }

    #[test]
    fn parses_destination_after_value_and_combined_options() {
        assert_eq!(
            parse_ssh_target(&["ssh", "-q", "-p", "2222", "-iidentity", "user@Prod"]),
            Some("prod".into())
        );
        assert_eq!(
            parse_ssh_target(&["ssh", "-J", "bastion", "ssh://ops@[2001:db8::1]:22"]),
            Some("2001:db8::1".into())
        );
        assert_eq!(parse_ssh_target(&["ssh", "::1"]), Some("::1".into()));
        assert_eq!(
            parse_ssh_target(&["ssh", "prod", "-p", "2222", "true"]),
            Some("prod".into())
        );
        assert_eq!(
            parse_ssh_target(&["ssh", "prod", "true", "-p", "2222"]),
            Some("prod".into())
        );
        assert_eq!(
            parse_ssh_target(&["ssh", "-F", "", "--", "prod", "-V"]),
            Some("prod".into())
        );
        assert_eq!(parse_ssh_target(&["ssh", "prod", "-p"]), None);
    }

    #[test]
    fn ignores_query_and_control_mode_invocations() {
        assert_eq!(parse_ssh_target(&["ssh", "-G", "prod"]), None);
        assert_eq!(parse_ssh_target(&["ssh", "-O", "check", "prod"]), None);
        assert_eq!(parse_ssh_target(&["ssh", "-Q", "cipher"]), None);
        assert_eq!(parse_ssh_target(&["ssh", "prod", "-Ocheck"]), None);
    }
}
