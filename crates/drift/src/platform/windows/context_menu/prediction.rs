//! Both lists must independently have one candidate. A cached state belongs
//! to the previous selection. Only the current handler can authorize a click.
use super::Hint;

enum MatchRule {
    Native,
    InspectSubmenu,
}

impl MatchRule {
    fn for_hint(hint: &Hint) -> Option<Self> {
        if hint.label.trim().is_empty() || (hint.submenu && !hint.enabled) {
            None
        } else if hint.identity.is_some() {
            Some(Self::Native)
        } else if hint.submenu {
            Some(Self::InspectSubmenu)
        } else {
            None
        }
    }

    // Count duplicates before checking state. A disabled sibling must
    // never redirect a click to another enabled command.
    fn candidate(&self, wanted: &Hint, actual: &Hint) -> bool {
        match self {
            Self::Native => actual.identity == wanted.identity,
            Self::InspectSubmenu => actual.submenu && actual.label == wanted.label,
        }
    }
}

fn unique<'a>(hints: impl Iterator<Item = &'a Hint>, wanted: &Hint) -> Option<(usize, &'a Hint)> {
    let rule = MatchRule::for_hint(wanted)?;
    let mut matches = hints.enumerate().filter(|(_, h)| rule.candidate(wanted, h));
    let found = matches.next()?;
    matches.next().is_none().then_some(found)
}

pub(super) fn accepts_preview(siblings: &[Hint], hint: &Hint) -> bool {
    unique(siblings.iter(), hint).is_some()
}

pub(super) fn resolve_prediction<'a>(
    hints: impl Iterator<Item = &'a Hint>,
    wanted: &Hint,
) -> Option<usize> {
    let (index, actual) = unique(hints, wanted)?;
    if !actual.enabled
        || actual.checked != wanted.checked
        || actual.label != wanted.label
        || actual.submenu != wanted.submenu
    {
        return None;
    }
    Some(index)
}
