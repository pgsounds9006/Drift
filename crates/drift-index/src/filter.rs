//! One component at a time. Both collection and search use the same grammar.
use drift_core::v1::{
    IndexNameRules, IndexedEntry, ItemKind, SearchError, path_value::Representation,
};

// Match one whole component. Keep a single backtracking point for the
// last star; a pattern cannot trigger recursive or exponential matching.
pub(super) fn matches(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star = None;
    while n < name.len() {
        if pattern.get(p) == Some(&'*') {
            p += 1;
            star = Some((p, n));
        } else if pattern.get(p).is_some_and(|&c| c == '?' || c == name[n]) {
            p += 1;
            n += 1;
        } else if let Some((resume, at)) = star {
            p = resume;
            n = at + 1;
            star = Some((resume, n));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

#[derive(Clone)]
pub struct NameFilter {
    rules: IndexNameRules,
    include: Vec<Vec<char>>,
    files: Vec<Vec<char>>,
    folders: Vec<Vec<char>>,
    sensitive: bool,
}
impl NameFilter {
    /// The editor checks each field before applying the complete rule set.
    pub fn valid_pattern(pattern: &str) -> bool {
        !pattern.is_empty() && !pattern.contains(['/', '\\', '\0'])
    }

    pub fn new(rules: &IndexNameRules, sensitive: Option<bool>) -> Result<Self, SearchError> {
        let compile = |patterns: &[String]| {
            patterns
                .iter()
                .map(|p| {
                    if !Self::valid_pattern(p) {
                        return Err(SearchError::InvalidResult);
                    }
                    Ok(if sensitive.ok_or(SearchError::InvalidResult)? {
                        p.chars().collect()
                    } else {
                        p.to_lowercase().chars().collect()
                    })
                })
                .collect::<Result<Vec<_>, _>>()
        };
        Ok(Self {
            rules: rules.clone(),
            include: compile(&rules.include_files)?,
            files: compile(&rules.exclude_files)?,
            folders: compile(&rules.exclude_folders)?,
            sensitive: sensitive.unwrap_or(false),
        })
    }

    pub fn allows(&self, row: &IndexedEntry) -> Result<bool, SearchError> {
        if self.rules.exclude_hidden && row.hidden
            || self.rules.exclude_system_managed && row.system_managed
        {
            return Ok(false);
        }
        let folder = row.kind() == ItemKind::Folder;
        let exclude = if folder { &self.folders } else { &self.files };
        let required = !folder && !self.include.is_empty();
        if !required && exclude.is_empty() {
            return Ok(true);
        }
        // A lossy conversion is fine for matching query text, never a filter.
        let Some(Representation::Text(name)) = &row
            .name
            .as_ref()
            .ok_or(SearchError::InvalidResult)?
            .representation
        else {
            return Err(SearchError::InvalidResult);
        };
        let chars: Vec<_> = if self.sensitive {
            name.chars().collect()
        } else {
            name.to_lowercase().chars().collect()
        };
        Ok(
            (!required || self.include.iter().any(|p| matches(p, &chars)))
                && !exclude.iter().any(|p| matches(p, &chars)),
        )
    }
}
