use crate::v1::{Empty, Placement, PlacementPreview, placement_preview::Outcome};

impl Placement {
    #[must_use]
    pub fn preview(self) -> PlacementPreview {
        let outcome = match (self.source_index, self.gap) {
            (_, None) => Outcome::Outside(Empty {}),
            (_, Some(gap)) if gap > self.count => Outcome::Invalid(Empty {}),
            (None, Some(gap)) => Outcome::InsertAt(gap),
            (Some(old), _) if old >= self.count => Outcome::Invalid(Empty {}),
            (Some(old), Some(gap)) => {
                let index = gap - u64::from(old < gap);
                if old == index {
                    Outcome::UnchangedAt(index)
                } else {
                    Outcome::MoveTo(index)
                }
            }
        };
        PlacementPreview {
            outcome: Some(outcome),
        }
    }
}

impl PlacementPreview {
    pub fn changes_order(&self) -> bool {
        matches!(
            self.outcome,
            Some(Outcome::InsertAt(_) | Outcome::MoveTo(_))
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    #[test]
    fn preview_is_replayable_and_distinguishes_external_items_from_reordering() {
        assert!(!PlacementPreview::default().changes_order());
        for (source_index, gap, expected, changes_order) in [
            (None, Some(3), Outcome::InsertAt(3), true),
            (Some(0), Some(3), Outcome::MoveTo(2), true),
            (Some(2), Some(0), Outcome::MoveTo(0), true),
            (Some(1), Some(1), Outcome::UnchangedAt(1), false),
            (Some(1), Some(2), Outcome::UnchangedAt(1), false),
            (Some(3), Some(2), Outcome::Invalid(Empty {}), false),
            (None, Some(4), Outcome::Invalid(Empty {}), false),
            (Some(1), None, Outcome::Outside(Empty {}), false),
        ] {
            let input = Placement {
                count: 3,
                source_index,
                gap,
            };
            let preview = Placement::decode(&*input.encode_to_vec())
                .unwrap()
                .preview();
            assert_eq!(preview.outcome, Some(expected));
            assert_eq!(preview.changes_order(), changes_order);
            assert_eq!(
                PlacementPreview::decode(&*preview.encode_to_vec()).unwrap(),
                preview
            );
        }
    }
}
