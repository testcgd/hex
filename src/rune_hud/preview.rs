//! Windows preview-build geometry, in logical points on the pointer display.

use std::sync::Mutex;
use std::sync::atomic::Ordering;

use rune::ScreenEdge;

use super::{BOTTOM_OFFSET, LIVE_TEXT_GAP, TOP_OFFSET, WINDOW, classic, dot_scope};
use crate::app_settings::IndicatorPosition;
use crate::rune_ui::live_text::Spot;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Group {
    position: IndicatorPosition,
    pub(super) scale: f32,
    classic: bool,
}

impl Group {
    pub(crate) fn new(position: IndicatorPosition, scale: f32, classic: bool) -> Self {
        Self {
            position,
            scale,
            classic,
        }
    }

    pub(super) fn current(position: IndicatorPosition) -> Self {
        Self::new(
            position,
            crate::app_settings::indicator_size().hud_scale(),
            crate::labs::classic_indicator(),
        )
    }

    pub(crate) fn window(self) -> (f32, f32) {
        (WINDOW.0 * self.scale, WINDOW.1 * self.scale)
    }

    pub(crate) fn plate_height(self) -> f32 {
        let height = if self.classic {
            classic::CAPSULE_HEIGHT
        } else {
            dot_scope::PLATE_HEIGHT
        };
        height * self.scale
    }

    pub(super) fn base_margin(self) -> f32 {
        if self.position == IndicatorPosition::Bottom {
            BOTTOM_OFFSET
        } else {
            TOP_OFFSET
        }
    }

    pub(crate) fn words_spot(self, dock_shift: f32) -> Spot {
        let (edge, inside) = match self.position {
            IndicatorPosition::Top => (ScreenEdge::Top, self.plate_height() / 2.0 + LIVE_TEXT_GAP),
            IndicatorPosition::Bottom => (
                ScreenEdge::Bottom,
                self.plate_height() / 2.0 + LIVE_TEXT_GAP,
            ),
            // A failure/confirmation may still need the hidden HUD's usual place.
            IndicatorPosition::Hidden => (ScreenEdge::Top, -self.plate_height() / 2.0),
        };
        Spot::Edge(
            edge,
            self.base_margin() + dock_shift + self.window().1 / 2.0 + inside,
        )
    }

    // A settings change can reach the UI before the HUD's placement message.
    // A shift measured for an old edge, size, or style belongs to that layout.
    fn resolve(self, saved: Option<(Self, Spot)>) -> Spot {
        saved
            .filter(|(group, _)| *group == self)
            .map_or_else(|| self.words_spot(0.0), |(_, spot)| spot)
    }
}

static PLACEMENT: Mutex<Option<(Group, Spot)>> = Mutex::new(None);

pub(crate) fn live_text_place() -> Spot {
    let current = Group::current(crate::app_settings::indicator_position());
    let saved = *PLACEMENT.lock().unwrap_or_else(|e| e.into_inner());
    current.resolve(saved)
}

pub(super) fn set_live_text(group: Group, dock_shift: f32) {
    let next = Some((group, group.words_spot(dock_shift)));
    {
        let mut saved = PLACEMENT.lock().unwrap_or_else(|e| e.into_inner());
        if *saved == next {
            return;
        }
        *saved = next;
    }
    crate::rune_ui::live_text::refresh_layout();
}

impl super::Hud {
    pub(super) fn set_position(&mut self, position: IndicatorPosition) {
        let was_hidden = self.position == IndicatorPosition::Hidden;
        self.position = position;
        if self.is_shown() {
            self.sync_placement();
            return;
        }
        // A notice may be visible on its own before the first HUD frame.
        set_live_text(Group::current(position), 0.0);
        // A model can still have exit-animation frames after a cancel.
        // Only resume for a capture the listener is actually recording.
        if was_hidden && position != IndicatorPosition::Hidden && self.model.recording() {
            self.reveal(true);
            if self.is_shown() {
                self.animating.store(true, Ordering::Release);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use IndicatorPosition::{Bottom, Hidden, Top};

    #[test]
    fn all_sizes_keep_both_styles_centered_and_six_points_from_the_words() {
        for (position, edge, base) in [
            (Top, ScreenEdge::Top, TOP_OFFSET),
            (Bottom, ScreenEdge::Bottom, BOTTOM_OFFSET),
        ] {
            for (classic, height) in [
                (false, dot_scope::PLATE_HEIGHT),
                (true, classic::CAPSULE_HEIGHT),
            ] {
                for scale in [0.85, 1.0, 1.15, 1.30] {
                    let group = Group::new(position, scale, classic);
                    let (width, window_height) = group.window();
                    let shift = 23.0;
                    let center = base + shift + window_height * 0.5;
                    let far = center + height * scale * 0.5;
                    assert_eq!(group.plate_height(), height * scale);
                    assert!(window_height >= (height + 2.0 * 19.0) * scale);
                    assert!(width >= (280.0 + 24.0) * scale);
                    let Spot::Edge(actual_edge, words) = group.words_spot(shift) else {
                        panic!("expected a work-area edge");
                    };
                    assert_eq!(actual_edge, edge);
                    assert!((words - far - LIVE_TEXT_GAP).abs() < 0.001);
                }
            }
        }
    }

    #[test]
    fn stale_dock_positions_never_escape_into_a_new_layout() {
        let top = Group::new(Top, 1.0, false);
        let saved = Some((top, top.words_spot(32.0)));
        assert_eq!(top.resolve(saved), top.words_spot(32.0));
        for group in [
            Group::new(Bottom, 1.0, false),
            Group::new(Hidden, 1.0, false),
            Group::new(Top, 1.3, false),
            Group::new(Top, 1.0, true),
        ] {
            assert_eq!(group.resolve(saved), group.words_spot(0.0));
            assert_eq!(group.resolve(None), group.words_spot(0.0));
        }
        let hidden = Group::new(Hidden, 1.0, false);
        assert_eq!(hidden.words_spot(0.0), Spot::Edge(ScreenEdge::Top, 39.0));
        assert_eq!(
            top.resolve(Some((hidden, hidden.words_spot(0.0)))),
            top.words_spot(0.0)
        );
    }
}
