//! Resolve internal addresses without opening a window or reading user data.
use crate::v1::TabRef;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InternalPage {
    Settings,
    Files,
    ContextMenu,
    Appearance,
    Navigation,
    Index,
    Shortcuts,
    About,
    OpenTabs,
}

impl InternalPage {
    const ALL: [Self; 9] = [
        Self::Settings,
        Self::Files,
        Self::ContextMenu,
        Self::Appearance,
        Self::Navigation,
        Self::Index,
        Self::Shortcuts,
        Self::About,
        Self::OpenTabs,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "drift://settings",
            Self::Files => "drift://settings/files",
            Self::ContextMenu => "drift://settings/context-menu",
            Self::Appearance => "drift://settings/appearance",
            Self::Index => "drift://settings/index",
            Self::Navigation => "drift://settings/navigation",
            Self::Shortcuts => "drift://settings/shortcuts",
            Self::About => "drift://about",
            Self::OpenTabs => TabRef::COLLECTION,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InternalUri {
    Page(InternalPage),
    History,
    Trash,
    Tab(TabRef),
}

const HISTORY: &str = "drift://history";
const TRASH: &str = "drift://trash";

impl fmt::Display for InternalUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Page(page) => f.write_str(page.as_str()),
            Self::History => f.write_str(HISTORY),
            Self::Trash => f.write_str(TRASH),
            Self::Tab(tab) => f.write_str(&tab.uri()),
        }
    }
}

impl InternalUri {
    /// Reserve the whole scheme, even for unknown or malformed names.
    pub fn has_scheme(text: &str) -> bool {
        text.split_once(':')
            .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("drift"))
    }

    pub fn parse(text: &str) -> Option<Self> {
        let uri = text.strip_suffix('/').unwrap_or(text);
        if uri.eq_ignore_ascii_case(HISTORY) {
            return Some(Self::History);
        }
        if uri.eq_ignore_ascii_case(TRASH) {
            return Some(Self::Trash);
        }
        // Addresses copied before the settings reorganization remain usable.
        if uri.eq_ignore_ascii_case("drift://settings/interaction") {
            return Some(Self::Page(InternalPage::Files));
        }
        if uri.eq_ignore_ascii_case("drift://settings/tabs") {
            return Some(Self::Page(InternalPage::Navigation));
        }
        if let Some(page) = InternalPage::ALL
            .into_iter()
            .find(|page| page.as_str().eq_ignore_ascii_case(uri))
        {
            return Some(Self::Page(page));
        }
        TabRef::from_uri(&uri.to_ascii_lowercase()).map(Self::Tab)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_unknown_drift_addresses_stay_reserved() {
        let window = "a123456789abcdef0123456789abcdef";
        let tabs = [
            InternalUri::History,
            InternalUri::Trash,
            InternalUri::Tab(TabRef::checked(window, u64::MAX).unwrap()),
        ];
        for name in InternalPage::ALL
            .into_iter()
            .map(InternalUri::Page)
            .chain(tabs)
        {
            let uri = name.to_string();
            assert!(InternalUri::has_scheme(&uri));
            assert_eq!(InternalUri::parse(&uri), Some(name.clone()));
            assert_eq!(
                InternalUri::parse(&format!("{uri}/").to_uppercase()),
                Some(name)
            );
        }
        for (old, page) in [
            ("interaction", InternalPage::Files),
            ("tabs", InternalPage::Navigation),
        ] {
            assert_eq!(
                InternalUri::parse(&format!("drift://settings/{old}/")),
                Some(InternalUri::Page(page))
            );
        }
        for text in [
            "DRIFT:",
            "drift://settings/../about",
            "drift://history?tab=1",
            "drift://about#details",
            "drift://tabs//",
            "drift://tabs/123",
            "drift://tabs/a123456789abcdef0123456789abcdef-0",
            "drift://tabs/a123456789abcdef0123456789abcdef-01",
            "drift://tabs/a123456789abcdef0123456789abcdef-+2",
            "drift://tabs/a123456789abcdef0123456789abcdef-18446744073709551616",
            "drift://tabs/a123456789abcdef0123456789abcdef-1?scan",
        ] {
            assert!(InternalUri::has_scheme(text));
            assert_eq!(InternalUri::parse(text), None);
        }
        assert!(!InternalUri::has_scheme(r"C:\work\drift"));
    }
}
