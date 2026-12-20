use crate::v1::{Placement, PlacementPreview, placement_preview::Effect};

impl Placement {
    #[must_use]
    pub fn preview(self) -> PlacementPreview {
        let (effect, final_index) = match (self.source_index, self.gap) {
            (_, None) => (Effect::Outside, None),
            (_, Some(gap)) if gap > self.count => (Effect::Invalid, None),
            (None, Some(gap)) => (Effect::Insert, Some(gap)),
            (Some(old), _) if old >= self.count => (Effect::Invalid, None),
            (Some(old), Some(gap)) => {
                let index = gap - u64::from(old < gap);
                let change = if old == index {
                    Effect::Unchanged
                } else {
                    Effect::Move
                };
                (change, Some(index))
            }
        };
        PlacementPreview {
            effect: effect.into(),
            final_index,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    #[test]
    fn preview_is_replayable_and_distinguishes_external_items_from_reordering() {
        for (source_index, gap, effect, index) in [
            (None, Some(3), Effect::Insert, Some(3)),
            (Some(0), Some(3), Effect::Move, Some(2)),
            (Some(2), Some(0), Effect::Move, Some(0)),
            (Some(1), Some(1), Effect::Unchanged, Some(1)),
            (Some(1), Some(2), Effect::Unchanged, Some(1)),
            (Some(3), Some(2), Effect::Invalid, None),
            (None, Some(4), Effect::Invalid, None),
            (Some(1), None, Effect::Outside, None),
        ] {
            let input = Placement {
                count: 3,
                source_index,
                gap,
            };
            let preview = Placement::decode(&*input.encode_to_vec())
                .unwrap()
                .preview();
            assert_eq!((preview.effect(), preview.final_index), (effect, index));
            assert_eq!(
                PlacementPreview::decode(&*preview.encode_to_vec()).unwrap(),
                preview
            );
        }
    }
}
