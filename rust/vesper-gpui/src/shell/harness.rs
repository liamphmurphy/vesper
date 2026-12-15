use super::*;
mod character;

impl Workspace {
    pub(super) fn harness_character(
        &self,
        slot: &'static str,
        harness: &str,
        size: f32,
        working: bool,
    ) -> impl IntoElement + use<> {
        character::Character {
            slot,
            harness: harness.into(),
            size,
            working,
            still: self.hub.appearance.still,
        }
    }
}
