//! The session owns navigation. A listing materializes just the state needed
//! for that tab, including when a search or history tab originated in Trash.
use super::{Filter, Listing};
use crate::{localization::Message, search::Search};
use drift_core::v1::{Tab, tab::Content};

#[derive(Clone, Default)]
pub(crate) struct Trash {
    pub ids: Vec<Vec<u8>>,
    pub incomplete: bool,
    pub error: Option<Message>,
}

pub(crate) enum ListingSource {
    Directory { filter: Option<Box<Filter>> },
    Trash(Trash),
    History,
    Collection { filter: Option<Box<Filter>> },
    Analysis(Box<super::analysis::Analysis>),
    Search(Box<Search>),
}

impl Default for ListingSource {
    fn default() -> Self {
        Self::Directory { filter: None }
    }
}

impl ListingSource {
    fn for_tab(tab: &Tab) -> Self {
        match tab.content.as_ref().expect("valid tab") {
            Content::Search(_) => Self::Search(Box::default()),
            Content::Collection(_) => Self::Collection { filter: None },
            Content::Recent(_) => Self::History,
            Content::Analysis(_) => Self::Analysis(Box::default()),
            Content::Navigation(_) if tab.is_trash() => Self::Trash(Trash::default()),
            Content::Navigation(_) => Self::default(),
        }
    }

    pub(super) fn filter_mut(&mut self) -> Option<&mut Filter> {
        match self {
            Self::Directory { filter } | Self::Collection { filter } => filter.as_deref_mut(),
            _ => None,
        }
    }

    pub(crate) fn search_mut(&mut self) -> Option<&mut Search> {
        match self {
            Self::Search(search) => Some(search),
            _ => None,
        }
    }
}

impl Listing {
    pub(crate) fn analysis(&self) -> Option<&super::analysis::Analysis> {
        match &self.source {
            ListingSource::Analysis(a) => Some(a),
            _ => None,
        }
    }

    pub(crate) fn analysis_mut(&mut self) -> Option<&mut super::analysis::Analysis> {
        match &mut self.source {
            ListingSource::Analysis(a) => Some(a),
            _ => None,
        }
    }

    pub(crate) fn for_tab(tab: &Tab) -> Self {
        Self {
            source: ListingSource::for_tab(tab),
            ..Default::default()
        }
    }

    pub(crate) fn is_directory(&self) -> bool {
        matches!(self.source, ListingSource::Directory { .. })
    }

    pub(crate) fn is_collection(&self) -> bool {
        matches!(self.source, ListingSource::Collection { .. })
    }

    pub(crate) fn is_history(&self) -> bool {
        matches!(self.source, ListingSource::History)
    }

    pub(crate) fn is_query_tab(&self) -> bool {
        matches!(
            self.source,
            ListingSource::History | ListingSource::Search(_)
        )
    }

    pub(crate) fn search(&self) -> Option<&Search> {
        match &self.source {
            ListingSource::Search(search) => Some(search),
            _ => None,
        }
    }

    pub(crate) fn trash(&self) -> Option<&Trash> {
        match &self.source {
            ListingSource::Trash(trash) => Some(trash),
            _ => None,
        }
    }

    pub(crate) fn filter(&self) -> Option<&Filter> {
        match &self.source {
            ListingSource::Directory { filter } | ListingSource::Collection { filter } => {
                filter.as_deref()
            }
            _ => None,
        }
    }
}
