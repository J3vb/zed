//! Things a person says to Zed itself instead of to the agent.

/// Whether this means "stop", and nothing else.
pub fn is_stop_command(text: &str) -> bool {
    const STOP: &[&str] = &[
        "stop",
        "stop stop",
        "stop it",
        "stop now",
        "stop work",
        "stop working",
        "stop that",
        "please stop",
        "ok stop",
        "okay stop",
        "oke stop",
        "oké stop",
        "zed stop",
        "stop maar",
        "stop eens",
        "stop even",
        "stop nu",
        "stop daarmee",
        "stop ermee",
        "stop met werken",
        "stop alsjeblieft",
        "stop alstublieft",
        "nee stop",
        "no stop",
        "wacht stop",
        "wait stop",
    ];
    STOP.contains(&words(text).as_str())
}

/// Whether this is only thinking aloud, like "uhm", which is nothing to answer.
pub(crate) fn is_only_hesitation(text: &str) -> bool {
    const HESITATIONS: &[&str] = &["eh", "ehm", "euh", "euhm", "erm"];
    let words = words(text);
    !words.is_empty()
        && words.split(' ').all(|word| {
            let mut letters: Vec<char> = word.chars().collect();
            letters.dedup();
            // Humming comes out in many spellings: "Humm", "Hmm", "Humum".
            letters.iter().all(|letter| "hmu".contains(*letter))
                || HESITATIONS.contains(&letters.into_iter().collect::<String>().as_str())
        })
}

fn words(text: &str) -> String {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_bare_stop_stops_the_work() {
        for text in ["Stop.", "Stop maar.", "Oké, stop!", "Stop, stop."] {
            assert!(is_stop_command(text), "{text}");
        }
        for text in ["Stop, do this.", "Voeg een stopknop toe.", ""] {
            assert!(!is_stop_command(text), "{text}");
        }
    }

    #[test]
    fn thinking_aloud_is_not_a_message() {
        for text in ["Humm.", "Humum.", "Uh, uhm...", "Hmmm", "Ehh."] {
            assert!(is_only_hesitation(text), "{text}");
        }
        for text in ["Uh, ja.", "Hem.", "Hé", "Ja.", "Nee", "Ok", ""] {
            assert!(!is_only_hesitation(text), "{text}");
        }
    }
}
