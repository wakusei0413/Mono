//! Stable geometry at the boundary between animation and GPUI painting.
//!
//! Keep the spring/tween in logical units. Construct a grid from the window
//! scale each frame and snap only the result. Never feed it back to a spring.
//! For groups use one shared snapped origin and fixed slot spacing. For a
//! continuous zoom keep the outer rect fixed and animate the content inside it.

/// Converts logical pixels to the current window's physical pixel grid.
#[derive(Clone, Copy, Debug)]
pub struct PixelGrid(f32);

#[derive(Clone, Copy, Debug)]
pub struct PixelSlot {
    pub origin: f32,
    pub extent: f32,
}

impl PixelGrid {
    pub fn new(scale: f32) -> Self {
        Self(if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        })
    }

    /// Use the same result for all layers sharing a baseline.
    pub fn snap(self, logical: f32) -> f32 {
        (logical * self.0).round() / self.0
    }

    /// Anchor a fixed-size slot at its center. Round size before position
    /// so moving either edge cannot stretch the sprite by a pixel.
    pub fn centered(self, center: f32, extent: f32) -> PixelSlot {
        let pixels = (extent * self.0).round().max(1.0);
        PixelSlot {
            origin: (center * self.0 - pixels * 0.5).round() / self.0,
            extent: pixels / self.0,
        }
    }

    /// Absolute position for repeated indicators. Pitch is independent of
    /// each child's animated appearance. All inputs and outputs are logical.
    pub fn slot(self, start: f32, pitch: f32, index: usize) -> f32 {
        self.snap(start) + index as f32 * self.snap(pitch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translating_sprite_keeps_its_physical_width_and_never_reverses() {
        for dpi in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let grid = PixelGrid::new(dpi);
            let mut last = f32::NEG_INFINITY;
            let mut width = None;
            for frame in -500..=500 {
                let center = frame as f32 * 0.073;
                let slot = grid.centered(center, 27.35);
                // Simulate the renderer rounding both edges separately.
                let left = (slot.origin * dpi).round();
                let right = ((slot.origin + slot.extent) * dpi).round();
                assert_eq!(right - left, *width.get_or_insert(right - left));
                assert!(left >= last);
                assert!(((left + right) * 0.5 - center * dpi).abs() <= 0.501);
                last = left;
            }
        }
    }

    #[test]
    fn scrolling_indicator_slots_keep_the_same_spacing() {
        for dpi in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let grid = PixelGrid::new(dpi);
            let mut spacing = None;
            for frame in 0..240 {
                let x = frame as f32 / 13.0;
                let positions = [0, 1, 2].map(|i| (grid.slot(x, 18.35, i) * dpi).round());
                for pair in positions.windows(2) {
                    let step = pair[1] - pair[0];
                    assert_eq!(step, *spacing.get_or_insert(step));
                }
            }
        }
    }
}
