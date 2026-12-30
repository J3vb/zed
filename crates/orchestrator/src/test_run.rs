use serde::{Deserialize, Serialize};

/// How the last tests of a task went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestRun {
    pub passed: u32,
    pub failed: u32,
}

impl TestRun {
    /// Finds the totals that well-known test programs print.
    pub fn from_output(output: &str) -> Option<Self> {
        let mut total = Self::default();
        let mut found = false;
        for line in output.lines() {
            let line = without_colors(line);
            let line = line.trim();
            // cargo prints one of these for each test program, the others print one line.
            let is_cargo = line.starts_with("test result:");
            let is_total = is_cargo
                || (line.starts_with("Summary [") && line.contains(" run:"))
                || line.starts_with("Tests:")
                || (line.starts_with("Tests ") && has_counts(line))
                || (line.starts_with("==") && line.contains(" in ") && has_counts(line));
            if !is_total {
                continue;
            }
            let counts = Self {
                passed: count_before(line, "passed"),
                failed: count_before(line, "failed") + count_before(line, "timed"),
            };
            if is_cargo {
                total.passed += counts.passed;
                total.failed += counts.failed;
            } else {
                total = counts;
            }
            found = true;
        }
        (found && total != Self::default()).then_some(total)
    }

    pub fn label(&self, place: &str) -> String {
        let (count, result) = match self.failed {
            0 => (self.passed, "passed"),
            failed => (failed, "failed"),
        };
        let tests = if count == 1 { "test" } else { "tests" };
        format!("{count} {tests} {result} {place}")
    }
}

fn has_counts(line: &str) -> bool {
    count_before(line, "passed") + count_before(line, "failed") > 0
}

fn count_before(line: &str, word: &str) -> u32 {
    let mut previous = "";
    for part in line.split_whitespace() {
        let part = part.trim_matches([',', ';', '.', '(', ')', '=', '|']);
        if part == word {
            return previous.parse().unwrap_or(0);
        }
        previous = part;
    }
    0
}

fn without_colors(line: &str) -> String {
    let mut result = String::with_capacity(line.len());
    let mut characters = line.chars();
    while let Some(character) = characters.next() {
        if character == '\u{1b}' {
            for character in characters.by_ref() {
                if character.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            result.push(character);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(output: &str) -> Option<(u32, u32)> {
        TestRun::from_output(output).map(|run| (run.passed, run.failed))
    }

    #[test]
    fn test_reads_the_totals_of_test_programs() {
        assert_eq!(
            run(
                "test result: ok. 12 passed; 0 failed; 1 ignored; 0 measured\n\
                 running 2 tests\n\
                 test result: FAILED. 1 passed; 1 failed; 0 ignored"
            ),
            Some((13, 1))
        );
        assert_eq!(
            run(
                "     Summary [   3.1s] 142 tests run: 140 passed, 1 failed, 1 timed out, 2 skipped"
            ),
            Some((140, 2))
        );
        assert_eq!(
            run("\u{1b}[31m=== \u{1b}[1m1 failed\u{1b}[0m, 7 passed in 0.12s ==="),
            Some((7, 1))
        );
        assert_eq!(
            run("Tests:       1 failed, 1 skipped, 5 passed, 7 total"),
            Some((5, 1))
        );
        assert_eq!(run(" Tests  3 passed (3)"), Some((3, 0)));
    }

    #[test]
    fn test_other_output_is_not_a_test_run() {
        assert_eq!(run("Compiling search v0.1.0\nThe check passed"), None);
        assert_eq!(run("test result: ok. 0 passed; 0 failed; 0 ignored"), None);
    }

    #[test]
    fn test_labels() {
        let label = |passed, failed| TestRun { passed, failed }.label("on the laptop");
        assert_eq!(label(142, 0), "142 tests passed on the laptop");
        assert_eq!(label(141, 1), "1 test failed on the laptop");
    }
}
