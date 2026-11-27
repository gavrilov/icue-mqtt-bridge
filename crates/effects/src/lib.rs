//! Lighting effects as pure functions of time.
//!
//! [`render`] fills one frame for one device. It has no state, does no I/O
//! and never looks at the clock: the caller passes the time since the effect
//! started, so every frame can be unit tested.

use std::f64::consts::TAU;

/// Opaque colour, 8 bit per channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Rgb = Rgb::new(0, 0, 0);
    pub const WHITE: Rgb = Rgb::new(255, 255, 255);

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Scales all channels by `factor` (clamped to 0..=1).
    pub fn scaled(self, factor: f64) -> Rgb {
        let f = factor.clamp(0.0, 1.0);
        Rgb::new(
            (f64::from(self.r) * f).round() as u8,
            (f64::from(self.g) * f).round() as u8,
            (f64::from(self.b) * f).round() as u8,
        )
    }

    /// Linear interpolation towards `other`; `t` is clamped to 0..=1.
    pub fn lerp(self, other: Rgb, t: f64) -> Rgb {
        let t = t.clamp(0.0, 1.0);
        let mix = |a: u8, b: u8| (f64::from(a) + (f64::from(b) - f64::from(a)) * t).round() as u8;
        Rgb::new(
            mix(self.r, other.r),
            mix(self.g, other.g),
            mix(self.b, other.b),
        )
    }

    /// Converts to hue (0..1), saturation (0..1) and value (0..1).
    pub fn to_hsv(self) -> (f64, f64, f64) {
        let r = f64::from(self.r) / 255.0;
        let g = f64::from(self.g) / 255.0;
        let b = f64::from(self.b) / 255.0;
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let delta = max - min;
        let hue = if delta == 0.0 {
            0.0
        } else if max == r {
            ((g - b) / delta).rem_euclid(6.0) / 6.0
        } else if max == g {
            ((b - r) / delta + 2.0) / 6.0
        } else {
            ((r - g) / delta + 4.0) / 6.0
        };
        let sat = if max == 0.0 { 0.0 } else { delta / max };
        (hue, sat, max)
    }

    /// Builds a colour from hue (wraps), saturation and value (clamped).
    pub fn from_hsv(hue: f64, sat: f64, value: f64) -> Rgb {
        let h = hue.rem_euclid(1.0) * 6.0;
        let s = sat.clamp(0.0, 1.0);
        let v = value.clamp(0.0, 1.0);
        let c = v * s;
        let x = c * (1.0 - (h.rem_euclid(2.0) - 1.0).abs());
        let (r, g, b) = match h as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        let m = v - c;
        Rgb::new(
            ((r + m) * 255.0).round() as u8,
            ((g + m) * 255.0).round() as u8,
            ((b + m) * 255.0).round() as u8,
        )
    }
}

/// Colour with alpha. Alpha 0 means "show the iCUE profile here".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    /// Fully transparent: the layer below (iCUE) is visible.
    pub const TRANSPARENT: Rgba = Rgba {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };

    pub const fn opaque(c: Rgb) -> Self {
        Self {
            r: c.r,
            g: c.g,
            b: c.b,
            a: 255,
        }
    }

    /// Cross-fade between two layer colours. A transparent end keeps the
    /// colour of the other end so fading in from the iCUE profile does not
    /// pass through black.
    pub fn lerp(self, other: Rgba, t: f64) -> Rgba {
        let t = t.clamp(0.0, 1.0);
        let (from, to) = match (self.a, other.a) {
            (0, _) => (Rgba { a: 0, ..other }, other),
            (_, 0) => (self, Rgba { a: 0, ..self }),
            _ => (self, other),
        };
        let mix = |a: u8, b: u8| (f64::from(a) + (f64::from(b) - f64::from(a)) * t).round() as u8;
        Rgba {
            r: mix(from.r, to.r),
            g: mix(from.g, to.g),
            b: mix(from.b, to.b),
            a: mix(from.a, to.a),
        }
    }
}

/// The effects a light can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Effect {
    #[default]
    Static,
    Breathing,
    ColorCycle,
    RainbowWave,
    ColorWave,
    Candle,
    Notify,
    Sunrise,
}

impl Effect {
    pub const ALL: [Effect; 8] = [
        Effect::Static,
        Effect::Breathing,
        Effect::ColorCycle,
        Effect::RainbowWave,
        Effect::ColorWave,
        Effect::Candle,
        Effect::Notify,
        Effect::Sunrise,
    ];

    /// Name shown in the effect list of MQTT controllers.
    pub fn name(self) -> &'static str {
        match self {
            Effect::Static => "Static",
            Effect::Breathing => "Breathing",
            Effect::ColorCycle => "Color cycle",
            Effect::RainbowWave => "Rainbow wave",
            Effect::ColorWave => "Color wave",
            Effect::Candle => "Candle",
            Effect::Notify => "Notify",
            Effect::Sunrise => "Sunrise",
        }
    }

    /// Whether the effect is drawn in the selected colour. Rainbow wave, Color
    /// cycle, Candle and Sunrise bring their own colours; a colour command
    /// without an explicit effect therefore switches those back to Static,
    /// otherwise picking a colour would have no visible result.
    pub fn uses_color(self) -> bool {
        matches!(
            self,
            Effect::Static | Effect::Breathing | Effect::ColorWave | Effect::Notify
        )
    }

    /// Parses an effect name; case, spaces, `_` and `-` are ignored, and a
    /// few aliases are accepted.
    pub fn from_name(name: &str) -> Option<Effect> {
        let key: String = name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        Some(match key.as_str() {
            "static" | "none" | "solid" => Effect::Static,
            "breathing" | "breathe" => Effect::Breathing,
            "colorcycle" | "colourcycle" => Effect::ColorCycle,
            "rainbowwave" | "rainbow" => Effect::RainbowWave,
            "colorwave" | "colourwave" => Effect::ColorWave,
            "candle" | "flicker" | "candleflicker" => Effect::Candle,
            "notify" | "pulseonce" | "pulse" => Effect::Notify,
            "sunrise" => Effect::Sunrise,
            _ => return None,
        })
    }
}

/// Inputs shared by all effects.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectParams {
    /// Selected colour at full brightness.
    pub color: Rgb,
    /// 0..=255.
    pub brightness: u8,
    /// Speed multiplier, 1.0 = default pace. See [`speed_multiplier`].
    pub speed: f64,
    /// Length of the Sunrise ramp in seconds.
    pub sunrise_secs: f64,
    /// Number of flashes of the Notify effect.
    pub notify_flashes: u32,
}

impl Default for EffectParams {
    fn default() -> Self {
        Self {
            color: Rgb::WHITE,
            brightness: 255,
            speed: 1.0,
            sunrise_secs: 900.0,
            notify_flashes: 3,
        }
    }
}

/// Maps the "Effect speed" number (1..=100, 50 = default) to a multiplier
/// between roughly 0.26x and 4x.
pub fn speed_multiplier(speed: u8) -> f64 {
    let s = f64::from(speed.clamp(1, 100));
    2f64.powf((s - 50.0) / 25.0)
}

const NOTIFY_FLASH_SECS: f64 = 0.7;
const CANDLE_COLOR: Rgb = Rgb::new(255, 140, 40);
const SUNRISE_START: Rgb = Rgb::new(255, 0, 0);
const SUNRISE_MID: Rgb = Rgb::new(255, 96, 0);
const SUNRISE_END: Rgb = Rgb::new(255, 197, 143);

/// Total length in seconds of effects that end by themselves.
///
/// * Notify ends and the caller returns to the previous state.
/// * Sunrise ends and then holds its final warm white.
pub fn finite_duration(effect: Effect, params: &EffectParams) -> Option<f64> {
    match effect {
        Effect::Notify => Some(
            f64::from(params.notify_flashes.max(1)) * NOTIFY_FLASH_SECS / params.speed.max(0.01),
        ),
        Effect::Sunrise => Some(params.sunrise_secs.max(1.0)),
        _ => None,
    }
}

/// Whether frames still change at `t` seconds; when false the caller can stop
/// its render loop after painting one more frame.
pub fn is_animating(effect: Effect, params: &EffectParams, t: f64) -> bool {
    match effect {
        Effect::Static => false,
        Effect::Sunrise | Effect::Notify => t < finite_duration(effect, params).unwrap_or(0.0),
        _ => true,
    }
}

fn smoothstep(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Deterministic pseudo random value in 0..1 for an integer lattice point.
fn hash01(n: i64, seed: u32) -> f64 {
    let mut x = (n as u64) ^ (u64::from(seed) << 32) ^ 0x9E37_79B9_7F4A_7C15;
    x ^= x >> 33;
    x = x.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    x ^= x >> 33;
    x = x.wrapping_mul(0xC4CE_B9FE_1A85_EC53);
    x ^= x >> 33;
    (x >> 11) as f64 / (1u64 << 53) as f64
}

/// Smooth 1-D value noise in 0..1.
fn noise(t: f64, seed: u32) -> f64 {
    let i = t.floor();
    let f = smoothstep(t - i);
    let a = hash01(i as i64, seed);
    let b = hash01(i as i64 + 1, seed);
    a + (b - a) * f
}

fn sunrise_color(progress: f64) -> (Rgb, f64) {
    let p = progress.clamp(0.0, 1.0);
    let color = if p < 0.5 {
        SUNRISE_START.lerp(SUNRISE_MID, p / 0.5)
    } else {
        SUNRISE_MID.lerp(SUNRISE_END, (p - 0.5) / 0.5)
    };
    // Start barely visible, end at full level; ease in so the first minutes
    // stay dim.
    let level = 0.02 + 0.98 * p * p;
    (color, level)
}

/// Flash intensity (0..=1) of the Notify effect at `t` seconds. Callers that
/// flash on top of another state blend towards [`notify_color`] by this value.
pub fn notify_level(params: &EffectParams, t: f64) -> f64 {
    let total = finite_duration(Effect::Notify, params).unwrap_or(0.0);
    if t < 0.0 || t >= total {
        return 0.0;
    }
    let flash = NOTIFY_FLASH_SECS / params.speed.max(0.01);
    let phase = (t / flash).fract();
    // Quick rise, hold, quick fall, short gap.
    if phase < 0.15 {
        smoothstep(phase / 0.15)
    } else if phase < 0.5 {
        1.0
    } else if phase < 0.7 {
        1.0 - smoothstep((phase - 0.5) / 0.2)
    } else {
        0.0
    }
}

/// Colour of a Notify flash at its peak. The level never drops below 50 % so
/// an alert stays visible when the light is dimmed.
pub fn notify_color(params: &EffectParams) -> Rgb {
    let level = f64::from(params.brightness) / 255.0;
    params.color.scaled(level.max(0.5))
}

/// Renders one frame.
///
/// * `t` - seconds since the effect started (never negative).
/// * `positions` - one value in 0..=1 per LED: its place along the device.
/// * `out` - one colour per LED, same order as `positions`.
pub fn render(effect: Effect, params: &EffectParams, t: f64, positions: &[f32], out: &mut [Rgb]) {
    let t = t.max(0.0);
    let level = f64::from(params.brightness) / 255.0;
    let speed = params.speed.max(0.01);
    let base = params.color;
    match effect {
        Effect::Static => out.fill(base.scaled(level)),
        Effect::Breathing => {
            let period = 4.0 / speed;
            let wave = 0.5 - 0.5 * (TAU * t / period).cos();
            out.fill(base.scaled(level * (0.06 + 0.94 * wave)));
        }
        Effect::ColorCycle => {
            let period = 60.0 / speed;
            let (hue, _, _) = base.to_hsv();
            out.fill(Rgb::from_hsv(hue + t / period, 1.0, level));
        }
        Effect::RainbowWave => {
            let period = 8.0 / speed;
            for (led, pos) in out.iter_mut().zip(positions) {
                *led = Rgb::from_hsv(f64::from(*pos) - t / period, 1.0, level);
            }
        }
        Effect::ColorWave => {
            let period = 3.0 / speed;
            for (led, pos) in out.iter_mut().zip(positions) {
                let phase = f64::from(*pos) - t / period;
                let wave = 0.5 + 0.5 * (TAU * phase).cos();
                *led = base.scaled(level * (0.08 + 0.92 * wave * wave));
            }
        }
        Effect::Candle => {
            for (led, pos) in out.iter_mut().zip(positions) {
                // Neighbouring LEDs share a flame "cell" so the flicker has
                // some spatial structure without looking like noise.
                let cell = (f64::from(*pos) * 6.0).floor() as u32;
                let slow = noise(t * 2.2 * speed, cell);
                let fast = noise(t * 9.0 * speed, cell.wrapping_add(101));
                let flicker = 0.72 + 0.20 * slow + 0.08 * fast;
                *led = CANDLE_COLOR.scaled(level * flicker);
            }
        }
        Effect::Notify => {
            out.fill(notify_color(params).scaled(notify_level(params, t)));
        }
        Effect::Sunrise => {
            let (color, ramp) = sunrise_color(t / params.sunrise_secs.max(1.0));
            out.fill(color.scaled(level * ramp));
        }
    }
    // Callers always pass matching slices; if `positions` is shorter the
    // spatial effects leave the tail at its previous value, so normalise it.
    if positions.len() < out.len()
        && matches!(
            effect,
            Effect::RainbowWave | Effect::ColorWave | Effect::Candle
        )
    {
        let fill = out
            .get(positions.len().saturating_sub(1))
            .copied()
            .unwrap_or(Rgb::BLACK);
        for led in out.iter_mut().skip(positions.len()) {
            *led = fill;
        }
    }
}

/// Turns raw LED coordinates into 0..=1 positions along the device's longer
/// axis. Devices whose LEDs all share one point are spread by index.
pub fn normalize_positions(points: &[(f64, f64)]) -> Vec<f32> {
    if points.is_empty() {
        return Vec::new();
    }
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for (x, y) in points {
        min_x = min_x.min(*x);
        max_x = max_x.max(*x);
        min_y = min_y.min(*y);
        max_y = max_y.max(*y);
    }
    let (span_x, span_y) = (max_x - min_x, max_y - min_y);
    let span = span_x.max(span_y);
    if !span.is_finite() || span <= f64::EPSILON {
        let n = points.len().max(2) as f32 - 1.0;
        return (0..points.len()).map(|i| i as f32 / n).collect();
    }
    points
        .iter()
        .map(|(x, y)| {
            let v = if span_x >= span_y {
                (x - min_x) / span_x
            } else {
                (y - min_y) / span_y
            };
            v as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(effect: Effect, params: &EffectParams, t: f64, n: usize) -> Vec<Rgb> {
        let positions: Vec<f32> = (0..n).map(|i| i as f32 / (n.max(2) - 1) as f32).collect();
        let mut out = vec![Rgb::BLACK; n];
        render(effect, params, t, &positions, &mut out);
        out
    }

    fn luma(c: Rgb) -> u32 {
        u32::from(c.r) + u32::from(c.g) + u32::from(c.b)
    }

    #[test]
    fn effect_names_round_trip() {
        for e in Effect::ALL {
            assert_eq!(Effect::from_name(e.name()), Some(e));
        }
        assert_eq!(Effect::from_name("rainbow_wave"), Some(Effect::RainbowWave));
        assert_eq!(Effect::from_name("Pulse once"), Some(Effect::Notify));
        assert_eq!(Effect::from_name("disco"), None);
    }

    #[test]
    fn hsv_round_trip() {
        for c in [
            Rgb::new(255, 0, 0),
            Rgb::new(0, 255, 0),
            Rgb::new(0, 0, 255),
            Rgb::new(255, 128, 0),
            Rgb::new(12, 200, 99),
            Rgb::WHITE,
            Rgb::BLACK,
        ] {
            let (h, s, v) = c.to_hsv();
            assert_eq!(Rgb::from_hsv(h, s, v), c);
        }
    }

    #[test]
    fn static_applies_brightness() {
        let p = EffectParams {
            color: Rgb::new(255, 100, 0),
            brightness: 128,
            ..Default::default()
        };
        let f = frame(Effect::Static, &p, 12.3, 5);
        assert!(f.iter().all(|c| *c == Rgb::new(128, 50, 0)));
        assert!(!is_animating(Effect::Static, &p, 0.0));
    }

    #[test]
    fn brightness_zero_is_black_for_every_effect() {
        let p = EffectParams {
            brightness: 0,
            ..Default::default()
        };
        for e in Effect::ALL {
            if e == Effect::Notify {
                continue; // Notify keeps a minimum level so alerts stay visible.
            }
            for t in [0.0, 0.5, 3.0] {
                assert!(frame(e, &p, t, 8).iter().all(|c| *c == Rgb::BLACK), "{e:?}");
            }
        }
    }

    #[test]
    fn breathing_is_periodic_smooth_and_keeps_the_hue() {
        let p = EffectParams {
            color: Rgb::new(0, 0, 255),
            ..Default::default()
        };
        let low = frame(Effect::Breathing, &p, 0.0, 1)[0];
        let high = frame(Effect::Breathing, &p, 2.0, 1)[0];
        assert!(low.b < 30 && high.b == 255);
        assert_eq!((high.r, high.g), (0, 0));
        assert_eq!(low, frame(Effect::Breathing, &p, 4.0, 1)[0]);
        // No visible jumps at 30 fps.
        let mut prev = low;
        for i in 1..=240 {
            let cur = frame(Effect::Breathing, &p, f64::from(i) / 30.0, 1)[0];
            assert!((i32::from(cur.b) - i32::from(prev.b)).abs() <= 8);
            prev = cur;
        }
    }

    #[test]
    fn speed_changes_the_period() {
        let fast = EffectParams {
            speed: 2.0,
            ..Default::default()
        };
        assert_eq!(frame(Effect::Breathing, &fast, 1.0, 1)[0], Rgb::WHITE);
        assert!((speed_multiplier(50) - 1.0).abs() < 1e-9);
        assert!(speed_multiplier(1) < 0.3 && speed_multiplier(100) > 3.9);
        assert!(speed_multiplier(0) > 0.0);
    }

    #[test]
    fn color_cycle_rotates_hue_at_constant_brightness() {
        let p = EffectParams {
            color: Rgb::new(255, 0, 0),
            ..Default::default()
        };
        assert_eq!(
            frame(Effect::ColorCycle, &p, 0.0, 1)[0],
            Rgb::new(255, 0, 0)
        );
        assert_eq!(
            frame(Effect::ColorCycle, &p, 20.0, 1)[0],
            Rgb::new(0, 255, 0)
        );
        assert_eq!(
            frame(Effect::ColorCycle, &p, 40.0, 1)[0],
            Rgb::new(0, 0, 255)
        );
        let f = frame(Effect::ColorCycle, &p, 7.0, 4);
        assert!(
            f.windows(2).all(|w| w[0] == w[1]),
            "all LEDs share the colour"
        );
    }

    #[test]
    fn rainbow_wave_is_spatial_and_moves() {
        let p = EffectParams::default();
        let f0 = frame(Effect::RainbowWave, &p, 0.0, 12);
        assert_ne!(f0[0], f0[6]);
        assert!(f0.iter().all(|c| c.r.max(c.g).max(c.b) == 255));
        let f1 = frame(Effect::RainbowWave, &p, 1.0, 12);
        assert_ne!(f0, f1);
        // One full period later the frame repeats.
        assert_eq!(f0, frame(Effect::RainbowWave, &p, 8.0, 12));
    }

    #[test]
    fn color_wave_travels_and_keeps_the_color() {
        let p = EffectParams {
            color: Rgb::new(0, 255, 0),
            ..Default::default()
        };
        let f0 = frame(Effect::ColorWave, &p, 0.0, 21);
        assert_eq!(f0[0], Rgb::new(0, 255, 0));
        assert!(f0[10].g < 40, "trough in the middle");
        assert!(f0.iter().all(|c| c.r == 0 && c.b == 0));
        let f1 = frame(Effect::ColorWave, &p, 1.5, 21);
        assert!(
            f1[10].g > 250,
            "crest moved to the middle after half a period"
        );
    }

    #[test]
    fn candle_is_warm_subtle_and_deterministic() {
        let p = EffectParams::default();
        let mut min = u32::MAX;
        let mut max = 0;
        for i in 0..300 {
            let f = frame(Effect::Candle, &p, f64::from(i) / 30.0, 6);
            for c in &f {
                assert!(c.r > c.g && c.g > c.b, "warm tone");
                min = min.min(luma(*c));
                max = max.max(luma(*c));
            }
        }
        assert!(min as f64 > max as f64 * 0.6, "flicker stays subtle");
        assert!(max > min, "it does flicker");
        assert_eq!(
            frame(Effect::Candle, &p, 3.21, 6),
            frame(Effect::Candle, &p, 3.21, 6)
        );
    }

    #[test]
    fn notify_flashes_n_times_then_ends() {
        let p = EffectParams {
            color: Rgb::new(255, 0, 0),
            notify_flashes: 3,
            ..Default::default()
        };
        let total = finite_duration(Effect::Notify, &p).unwrap();
        assert!((total - 2.1).abs() < 1e-9);
        let mut rises = 0;
        let mut prev_on = false;
        let mut t = 0.0;
        while t < total + 0.5 {
            let on = frame(Effect::Notify, &p, t, 1)[0].r > 127;
            if on && !prev_on {
                rises += 1;
            }
            prev_on = on;
            t += 0.01;
        }
        assert_eq!(rises, 3);
        assert_eq!(frame(Effect::Notify, &p, total + 0.01, 1)[0], Rgb::BLACK);
        assert!(is_animating(Effect::Notify, &p, 1.0));
        assert!(!is_animating(Effect::Notify, &p, total));
    }

    #[test]
    fn notify_stays_visible_at_low_brightness() {
        let p = EffectParams {
            brightness: 5,
            ..Default::default()
        };
        assert!(frame(Effect::Notify, &p, 0.2, 1)[0].r > 100);
    }

    #[test]
    fn sunrise_goes_from_deep_red_to_warm_white_and_holds() {
        let p = EffectParams {
            sunrise_secs: 100.0,
            ..Default::default()
        };
        let start = frame(Effect::Sunrise, &p, 0.0, 1)[0];
        assert!(start.r > 0 && start.r < 10 && start.g == 0 && start.b == 0);
        let end = frame(Effect::Sunrise, &p, 100.0, 1)[0];
        assert_eq!(end, Rgb::new(255, 197, 143));
        assert_eq!(end, frame(Effect::Sunrise, &p, 5000.0, 1)[0]);
        let mut prev = 0;
        for i in 0..=100 {
            let l = luma(frame(Effect::Sunrise, &p, f64::from(i), 1)[0]);
            assert!(l >= prev, "monotonic");
            prev = l;
        }
        assert!(is_animating(Effect::Sunrise, &p, 50.0));
        assert!(!is_animating(Effect::Sunrise, &p, 100.0));
    }

    #[test]
    fn normalize_positions_uses_the_longer_axis() {
        let strip = normalize_positions(&[(10.0, 5.0), (110.0, 5.0), (60.0, 5.0)]);
        assert_eq!(strip, vec![0.0, 1.0, 0.5]);
        let tall = normalize_positions(&[(1.0, 0.0), (2.0, 50.0), (1.5, 100.0)]);
        assert_eq!(tall, vec![0.0, 0.5, 1.0]);
        let same = normalize_positions(&[(3.0, 3.0), (3.0, 3.0), (3.0, 3.0)]);
        assert_eq!(same, vec![0.0, 0.5, 1.0]);
        assert_eq!(normalize_positions(&[(3.0, 3.0)]), vec![0.0]);
        assert!(normalize_positions(&[]).is_empty());
    }

    #[test]
    fn rgba_lerp_fades_from_transparent_without_passing_black() {
        let red = Rgba::opaque(Rgb::new(255, 0, 0));
        let mid = Rgba::TRANSPARENT.lerp(red, 0.5);
        assert_eq!((mid.r, mid.g, mid.b, mid.a), (255, 0, 0, 128));
        let mid = red.lerp(Rgba::TRANSPARENT, 0.5);
        assert_eq!((mid.r, mid.a), (255, 128));
        assert_eq!(
            red.lerp(Rgba::opaque(Rgb::BLACK), 1.0),
            Rgba::opaque(Rgb::BLACK)
        );
        assert_eq!(Rgba::TRANSPARENT.lerp(Rgba::TRANSPARENT, 0.3).a, 0);
    }

    #[test]
    fn render_handles_short_position_slices() {
        let mut out = vec![Rgb::BLACK; 4];
        render(
            Effect::RainbowWave,
            &EffectParams::default(),
            0.0,
            &[0.0, 0.5],
            &mut out,
        );
        assert_eq!(out[2], out[1]);
        assert_eq!(out[3], out[1]);
    }
}
