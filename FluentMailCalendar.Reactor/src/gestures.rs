//! Reconocimiento de gestos con el dedo o el raton, separado de la interfaz para poder probarlo.

use crate::model::SwipeAction;

/// Hasta aqui el movimiento aun no decide si es un deslizamiento o un desplazamiento de la lista.
const LOCK_DISTANCE: f64 = 12.0;
/// Un toque admite que el dedo se mueva un poco.
const TAP_DISTANCE: f64 = 8.0;
pub const SWIPE_COMMIT_DISTANCE: f64 = 110.0;
pub const PULL_COMMIT_DISTANCE: f64 = 70.0;
const PULL_MAX_DISTANCE: f64 = 110.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwipeEnd {
    Tap,
    Left,
    Right,
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwipeDrag {
    start_x: f64,
    start_y: f64,
    horizontal: Option<bool>,
    moved: bool,
}

impl SwipeDrag {
    pub fn new(x: f64, y: f64) -> Self {
        Self { start_x: x, start_y: y, horizontal: None, moved: false }
    }

    /// Desplazamiento de la fila. Un gesto vertical nunca la mueve: es la lista la que se desplaza.
    pub fn offset(&mut self, x: f64, y: f64) -> f64 {
        let (dx, dy) = (x - self.start_x, y - self.start_y);
        self.moved |= dx.abs() >= TAP_DISTANCE || dy.abs() >= TAP_DISTANCE;
        if self.horizontal.is_none() {
            if dx.abs() >= LOCK_DISTANCE && dx.abs() > dy.abs() {
                self.horizontal = Some(true);
            } else if dy.abs() >= LOCK_DISTANCE {
                self.horizontal = Some(false);
            }
        }
        if self.horizontal == Some(true) { dx } else { 0.0 }
    }

    pub fn finish(&mut self, x: f64, y: f64) -> SwipeEnd {
        let offset = self.offset(x, y);
        if !self.moved {
            SwipeEnd::Tap
        } else if offset <= -SWIPE_COMMIT_DISTANCE {
            SwipeEnd::Left
        } else if offset >= SWIPE_COMMIT_DISTANCE {
            SwipeEnd::Right
        } else {
            SwipeEnd::Nothing
        }
    }
}

/// Un lado sin accion configurada no se mueve.
pub fn allowed_offset(offset: f64, left: SwipeAction, right: SwipeAction) -> f64 {
    if (offset < 0.0 && left == SwipeAction::None) || (offset > 0.0 && right == SwipeAction::None) {
        0.0
    } else {
        offset
    }
}

pub fn pull_distance(start_y: f64, y: f64) -> f64 {
    (y - start_y).clamp(0.0, PULL_MAX_DISTANCE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_movement_is_a_tap() {
        let mut drag = SwipeDrag::new(100.0, 100.0);
        assert_eq!(drag.offset(103.0, 102.0), 0.0);
        assert_eq!(drag.finish(104.0, 103.0), SwipeEnd::Tap);
    }

    #[test]
    fn going_away_and_back_is_not_a_tap() {
        let mut drag = SwipeDrag::new(100.0, 100.0);
        assert_eq!(drag.offset(160.0, 100.0), 60.0);
        assert_eq!(drag.finish(100.0, 100.0), SwipeEnd::Nothing);
    }

    #[test]
    fn a_long_horizontal_movement_commits_in_its_direction() {
        let mut left = SwipeDrag::new(300.0, 50.0);
        assert_eq!(left.offset(280.0, 52.0), -20.0);
        assert_eq!(left.finish(180.0, 60.0), SwipeEnd::Left);
        let mut right = SwipeDrag::new(10.0, 50.0);
        assert_eq!(right.offset(40.0, 50.0), 30.0);
        assert_eq!(right.finish(130.0, 55.0), SwipeEnd::Right);
    }

    #[test]
    fn a_short_swipe_does_nothing() {
        let mut drag = SwipeDrag::new(300.0, 50.0);
        assert_eq!(drag.finish(250.0, 50.0), SwipeEnd::Nothing);
    }

    #[test]
    fn a_vertical_start_never_becomes_a_swipe() {
        let mut drag = SwipeDrag::new(100.0, 100.0);
        assert_eq!(drag.offset(102.0, 130.0), 0.0);
        assert_eq!(drag.offset(400.0, 130.0), 0.0);
        assert_eq!(drag.finish(400.0, 130.0), SwipeEnd::Nothing);
    }

    #[test]
    fn a_side_without_action_stays_still() {
        assert_eq!(allowed_offset(-50.0, SwipeAction::None, SwipeAction::Archive), 0.0);
        assert_eq!(allowed_offset(50.0, SwipeAction::None, SwipeAction::Archive), 50.0);
        assert_eq!(allowed_offset(50.0, SwipeAction::Delete, SwipeAction::None), 0.0);
    }

    #[test]
    fn the_pull_only_counts_downwards_and_has_a_limit() {
        assert_eq!(pull_distance(100.0, 50.0), 0.0);
        assert_eq!(pull_distance(100.0, 140.0), 40.0);
        assert_eq!(pull_distance(100.0, 900.0), PULL_MAX_DISTANCE);
    }
}
