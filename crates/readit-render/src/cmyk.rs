//! The colors of print on a screen. Inks do not mix as light does, so they
//! come from a table measured on real presses.

/// Red, green and blue for every mix of inks in steps of 1/8: cyan changes
/// slowest, then magenta, yellow and black.
static TABLE: &[u8; SIDE.pow(4) * 3] = include_bytes!("../assets/colors/cmyk.bin");

const SIDE: usize = 9;

/// The color of `inks`: cyan, magenta, yellow and black, from 0 to 1.
pub(crate) fn rgb(inks: [f32; 4]) -> [f32; 3] {
    let steps = inks.map(|ink| ink * (SIDE - 1) as f32);
    // The cell of the table where the color is, and how far into it.
    let cell = steps.map(|step| (step as usize).min(SIDE - 2));
    let mut mix = [0.0; 3];
    for corner in 0..1 << inks.len() {
        let mut index = 0;
        let mut weight = 1.0;
        for ink in 0..inks.len() {
            let is_far = corner >> ink & 1;
            let into = steps[ink] - cell[ink] as f32;
            index = index * SIDE + cell[ink] + is_far;
            weight *= if is_far == 1 { into } else { 1.0 - into };
        }
        for (part, byte) in mix.iter_mut().zip(&TABLE[index * 3..]) {
            *part += weight * f32::from(*byte) / 255.0;
        }
    }
    mix
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(inks: [f32; 4]) -> [u8; 3] {
        rgb(inks).map(|part| (part * 255.0).round() as u8)
    }

    #[test]
    fn pure_inks_have_the_colors_of_print() {
        let cases = [
            ([0.0; 4], [255; 3]),
            ([1.0, 0.0, 0.0, 0.0], [0, 174, 239]),
            ([0.0, 1.0, 0.0, 0.0], [237, 2, 140]),
            ([0.0, 0.0, 1.0, 0.0], [255, 241, 1]),
            ([0.0, 0.0, 0.0, 1.0], [35, 31, 32]),
            ([1.0; 4], [0; 3]),
        ];
        for (inks, expected) in cases {
            assert_eq!(bytes(inks), expected, "{inks:?}");
        }
    }

    #[test]
    fn colors_change_evenly_between_those_of_the_table() {
        for ink in 0..4 {
            let amount = |amount: f32| {
                let mut inks = [0.25; 4];
                inks[ink] = amount;
                rgb(inks)
            };
            let (from, to, near) = (amount(0.5), amount(0.625), amount(0.53125));
            assert_ne!(from, to);
            for part in 0..3 {
                let expected = from[part] * 0.75 + to[part] * 0.25;
                assert!((near[part] - expected).abs() < 1e-5, "ink {ink}");
            }
        }
    }
}
