//! Turns a streamed Markdown answer into sentences that can be read aloud.

const MIN_SENTENCE_CHARS: usize = 12;
const MAX_SENTENCE_CHARS: usize = 260;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    Dutch,
    English,
}

impl Language {
    pub fn code(self) -> &'static str {
        match self {
            Self::Dutch => "nl",
            Self::English => "en",
        }
    }

    /// `None` when the text has too little to go on, such as a file name.
    pub fn detect(text: &str) -> Option<Self> {
        const DUTCH: &[&str] = &[
            "de", "het", "een", "en", "ik", "je", "niet", "van", "dat", "dit", "met", "voor",
            "naar", "ook", "zijn", "heb", "heeft", "wordt", "kan", "maar", "er", "aan", "op", "te",
            "om", "bij", "nog", "wel", "geen", "wat", "hoe", "moet", "ja", "nee",
        ];
        const ENGLISH: &[&str] = &[
            "the", "a", "an", "and", "i", "you", "not", "of", "that", "this", "with", "for", "to",
            "also", "are", "have", "has", "be", "can", "but", "there", "on", "it", "by", "from",
            "what", "how", "should", "yes", "no", "will", "your", "do", "does",
        ];
        let mut dutch = 0;
        let mut english = 0;
        for word in text
            .split(|character: char| !character.is_alphanumeric())
            .map(str::to_lowercase)
        {
            dutch += DUTCH.contains(&word.as_str()) as usize;
            english += ENGLISH.contains(&word.as_str()) as usize;
        }
        match dutch.cmp(&english) {
            std::cmp::Ordering::Greater => Some(Self::Dutch),
            std::cmp::Ordering::Less => Some(Self::English),
            std::cmp::Ordering::Equal => None,
        }
    }
}

/// Collects streamed text and hands out whole sentences as soon as they are
/// complete, leaving out code blocks and tables.
#[derive(Default)]
pub struct SentenceSplitter {
    line: String,
    in_code_block: bool,
}

impl SentenceSplitter {
    pub fn push(&mut self, text: &str) -> Vec<String> {
        let mut sentences = Vec::new();
        for character in text.chars() {
            if character == '\n' {
                self.end_line(&mut sentences);
                continue;
            }
            // The last character is only known to end a sentence once
            // whitespace follows, otherwise "1.5" and "main.rs" would be cut.
            if character.is_whitespace() && self.at_sentence_end() {
                self.take_line(&mut sentences);
            } else {
                self.line.push(character);
            }
        }
        sentences
    }

    /// Hands out what is left at the end of an answer.
    pub fn finish(&mut self) -> Vec<String> {
        let mut sentences = Vec::new();
        self.end_line(&mut sentences);
        self.in_code_block = false;
        sentences
    }

    fn at_sentence_end(&self) -> bool {
        if self.is_unspoken_line() {
            return false;
        }
        let length = self.line.trim().chars().count();
        let ends_sentence = self
            .line
            .trim_end_matches(['"', '\'', ')', '*', '_', '”', '’'])
            .ends_with(['.', '!', '?', ':', ';', '…']);
        (ends_sentence && length >= MIN_SENTENCE_CHARS && !ends_with_abbreviation(&self.line))
            || length >= MAX_SENTENCE_CHARS
    }

    fn is_unspoken_line(&self) -> bool {
        let line = self.line.trim_start();
        self.in_code_block
            || line.starts_with("```")
            || line.starts_with("~~~")
            || line.starts_with('|')
    }

    fn end_line(&mut self, sentences: &mut Vec<String>) {
        let line = self.line.trim_start();
        if line.starts_with("```") || line.starts_with("~~~") {
            self.in_code_block = !self.in_code_block;
            self.line.clear();
        } else if self.is_unspoken_line() {
            self.line.clear();
        } else {
            self.take_line(sentences);
        }
    }

    fn take_line(&mut self, sentences: &mut Vec<String>) {
        let sentence = speakable(&std::mem::take(&mut self.line));
        if sentence.chars().any(char::is_alphanumeric) {
            sentences.push(sentence);
        }
    }
}

fn ends_with_abbreviation(line: &str) -> bool {
    let word = line
        .split_whitespace()
        .next_back()
        .unwrap_or_default()
        .trim_start_matches(['(', '"', '\''])
        .to_lowercase();
    matches!(
        word.as_str(),
        "bijv." | "bv." | "o.a." | "d.w.z." | "enz." | "nr." | "e.g." | "i.e." | "etc." | "vs."
    )
}

fn speakable(line: &str) -> String {
    let line = line.trim();
    let line = line.trim_start_matches(['#', '>', ' ']);
    let line = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .or_else(|| line.strip_prefix("+ "))
        .unwrap_or(line);
    let line = line
        .strip_prefix("[ ] ")
        .or_else(|| line.strip_prefix("[x] "))
        .unwrap_or(line);
    without_markup(line)
        .replace('_', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A line of Markdown as plain text.
pub fn without_markup(line: &str) -> String {
    let mut plain = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(character) = rest.chars().next() {
        if character == '['
            && let Some((label, after)) = markdown_link(rest)
        {
            plain.push_str(&without_markup(label));
            rest = after;
            continue;
        }
        if rest.starts_with("https://") || rest.starts_with("http://") {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            rest = &rest[end..];
            continue;
        }
        if !matches!(character, '*' | '`' | '~') {
            plain.push(character);
        }
        rest = &rest[character.len_utf8()..];
    }
    plain.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn markdown_link(text: &str) -> Option<(&str, &str)> {
    let (label, after) = text.strip_prefix('[')?.split_once("](")?;
    let (_, after) = after.split_once(')')?;
    (!label.contains(']')).then_some((label, after))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split_in_pieces(text: &str, size: usize) -> Vec<String> {
        let mut splitter = SentenceSplitter::default();
        let characters = text.chars().collect::<Vec<_>>();
        let mut sentences = characters
            .chunks(size)
            .flat_map(|piece| splitter.push(&piece.iter().collect::<String>()))
            .collect::<Vec<_>>();
        sentences.extend(splitter.finish());
        sentences
    }

    #[test]
    fn splits_the_same_however_the_text_arrives() {
        let text = "Het zoekveld is klaar. Ik heb `search.ts` aangepast naar versie 1.5 vandaag.\n\n- **Eerst** de tests\n- Dan de rest";
        let expected = [
            "Het zoekveld is klaar.",
            "Ik heb search.ts aangepast naar versie 1.5 vandaag.",
            "Eerst de tests",
            "Dan de rest",
        ];
        for size in [1, 3, 7, 500] {
            assert_eq!(split_in_pieces(text, size), expected, "pieces of {size}");
        }
    }

    #[test]
    fn leaves_out_code_tables_and_addresses() {
        let text = "Dit is de code:\n```rust\nlet a = 1. ;\n```\n| a | b |\n|---|---|\nZie [de uitleg](https://example.com/a_b) of https://example.com voor meer.";
        assert_eq!(
            split_in_pieces(text, 4),
            ["Dit is de code:", "Zie de uitleg of voor meer."]
        );
    }

    #[test]
    fn keeps_abbreviations_together() {
        assert_eq!(
            split_in_pieces("Je kunt bijv. de knop gebruiken. Dat werkt goed.", 5),
            ["Je kunt bijv. de knop gebruiken.", "Dat werkt goed."]
        );
    }

    #[test]
    fn an_unfinished_code_block_does_not_mute_the_next_answer() {
        let mut splitter = SentenceSplitter::default();
        splitter.push("```\nlet a = 1;");
        assert_eq!(splitter.finish(), Vec::<String>::new());
        splitter.push("Klaar met alles.");
        assert_eq!(splitter.finish(), ["Klaar met alles."]);
    }

    #[test]
    fn detects_dutch_and_english() {
        assert_eq!(
            Language::detect("Ik heb de tests voor je gedraaid."),
            Some(Language::Dutch)
        );
        assert_eq!(
            Language::detect("I ran the tests for you."),
            Some(Language::English)
        );
        assert_eq!(Language::detect("search.ts"), None);
    }
}
