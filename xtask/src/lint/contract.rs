//! Rule `contract-size`: `AGENTS.md` exists and stays short, so that every agent reads it whole.

use super::{Finding, Tree};

const CONTRACT: &str = "AGENTS.md";
/// `AGENTS.md` stays under this many lines.
const MAX_LINES: usize = 200;
const RULE: &str = "contract-size";

pub fn check(tree: &Tree) -> Option<Finding> {
    let Some(text) = tree.files.get(CONTRACT) else {
        return Some(Finding::new(CONTRACT, 1, RULE, "AGENTS.md is missing", ""));
    };
    let count = text.lines().count();
    (count >= MAX_LINES).then(|| {
        Finding::new(
            CONTRACT,
            MAX_LINES,
            RULE,
            format!("{count} lines, the contract stays under {MAX_LINES} so that every agent reads it whole"),
            "",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::super::fixture;
    use super::*;

    #[test]
    fn a_contract_under_the_limit_is_accepted_and_one_at_the_limit_is_not() {
        let short = "x\n".repeat(MAX_LINES - 1);
        assert_eq!(check(&fixture(&[(CONTRACT, &short)], &[])), None);
        let long = "x\n".repeat(MAX_LINES);
        let finding = check(&fixture(&[(CONTRACT, &long)], &[]));
        assert_eq!(finding.map(|f| (f.rule, f.line)), Some((RULE, MAX_LINES)));
    }

    #[test]
    fn a_missing_contract_is_a_finding() {
        assert_eq!(check(&fixture(&[], &[])).map(|f| f.rule), Some(RULE));
    }
}
