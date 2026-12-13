//! Hyprland's gradient is defined in normalized coordinates. One texture can
//! serve every channel width, display scale and signal level.
use crate::theme::MeterGradient;
use gpui::{
    App, Bounds, ContentMask, Global, Pixels, RenderImage, Window, fill, px, rgb, transparent_black,
};
use image::{Frame, Rgba, RgbaImage};
use moxcms::{Oklab, Rgb, TransferCharacteristics::Srgb};
use std::sync::Arc;

struct MeterTexture {
    gradient: MeterGradient,
    image: Arc<RenderImage>,
}

impl Global for MeterTexture {}

fn texture(gradient: MeterGradient, window: &mut Window, cx: &mut App) -> Arc<RenderImage> {
    if let Some(cached) = cx.try_global::<MeterTexture>() {
        if cached.gradient == gradient {
            return cached.image.clone();
        }
        cx.drop_image(cached.image.clone(), Some(window));
    }
    let pixels = rasterize(gradient.stops(), gradient.angle_degrees());
    let image = Arc::new(RenderImage::new([Frame::new(pixels)]));
    cx.set_global(MeterTexture {
        gradient,
        image: image.clone(),
    });
    image
}

fn rasterize(stops: &[u32], degrees: f32) -> RgbaImage {
    let stops: Vec<_> = stops
        .iter()
        .map(|color| {
            let [alpha, r, g, b] = color.to_be_bytes();
            let linear = |v| Srgb.linearize(f64::from(v) / 255.) as f32;
            (
                Oklab::from_linear_rgb(Rgb::new(linear(r), linear(g), linear(b))),
                f32::from(alpha),
            )
        })
        .collect();

    // Like Hyprland's gradient.glsl, interpolate evenly spaced stops in Oklab
    // with straight alpha. GPUI expects straight BGRA for its sprite atlas.
    // Compute the color transfer once per ramp entry when the theme changes.
    const STEPS_PER_SEGMENT: usize = 256;
    let last = (stops.len() - 1) * STEPS_PER_SEGMENT;
    let ramp: Vec<_> = (0..=last)
        .map(|step| {
            let left = step / STEPS_PER_SEGMENT;
            let (a, alpha_a) = stops[left];
            let (b, alpha_b) = stops[(left + 1).min(stops.len() - 1)];
            let t = (step % STEPS_PER_SEGMENT) as f32 / STEPS_PER_SEGMENT as f32;
            let rgb = (a + (b - a) * t).to_linear_rgb();
            let byte = |c: f32| (Srgb.gamma(f64::from(c).clamp(0., 1.)) * 255.).round() as u8;
            Rgba([
                byte(rgb.b),
                byte(rgb.g),
                byte(rgb.r),
                (alpha_a + (alpha_b - alpha_a) * t).round() as u8,
            ])
        })
        .collect();

    let (sin, cos) = degrees.to_radians().sin_cos();
    let y_weight = sin.abs();
    let x_weight = 1. - y_weight;
    const WIDTH: u32 = 256;
    const HEIGHT: u32 = 32;
    RgbaImage::from_fn(WIDTH, HEIGHT, |x, y| {
        let x = if cos < 0. { WIDTH - 1 - x } else { x };
        let y = if sin < 0. { HEIGHT - 1 - y } else { y };
        let position =
            x_weight * x as f32 / (WIDTH - 1) as f32 + y_weight * y as f32 / (HEIGHT - 1) as f32;
        ramp[(position * last as f32).round() as usize]
    })
}

pub(super) fn paint(
    gradient: MeterGradient,
    track: Bounds<Pixels>,
    bar: Bounds<Pixels>,
    control: u32,
    window: &mut Window,
    cx: &mut App,
) -> anyhow::Result<()> {
    let image = texture(gradient, window, cx);
    let radius = px(2.);
    window.with_content_mask(Some(ContentMask { bounds: bar }), |window| {
        window.paint_image(track, radius.into(), image, 0, false)?;
        if bar.size.width < track.size.width {
            // The sprite spans the full track. Round the moving tip with the
            // inner edge of an outline, clipped to the tip to retain the
            // original antialiasing of the stationary track corners.
            let tip_radius = radius.min(bar.size.width * 0.5);
            let tip = Bounds::from_corners(
                gpui::point(bar.right() - tip_radius, bar.top()),
                bar.bottom_right(),
            );
            window.with_content_mask(Some(ContentMask { bounds: tip }), |window| {
                window.paint_quad(
                    fill(bar.dilate(radius), transparent_black())
                        .corner_radii(radius + tip_radius)
                        .border_widths(radius)
                        .border_color(rgb(control)),
                );
            });
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_stops_use_oklab_and_straight_alpha_in_atlas_order() {
        let image = rasterize(&[0xffff0000, 0x000000ff], 0.);
        let pixel = |x| image.get_pixel(x, 4).0;
        assert_eq!(pixel(0), [0, 0, 255, 255]);
        assert_eq!(pixel(image.width() - 1), [255, 0, 0, 0]);
        // Oklab midpoint between sRGB red and blue is about #8c53a2.
        for (channel, expected) in pixel(128).into_iter().zip([162, 83, 140, 127]) {
            assert!(channel.abs_diff(expected) <= 1);
        }
    }

    #[test]
    fn direction_and_intermediate_stops_follow_normalized_track_space() {
        let stops = [0xffff0000, 0xff00ff00, 0xff0000ff];
        let down = rasterize(&stops, 90.);
        let (right, bottom) = (down.width() - 1, down.height() - 1);
        assert_eq!(down[(0, 0)], down[(right, 0)]);
        assert_eq!(down[(0, 0)].0, [0, 0, 255, 255]);
        assert_eq!(down[(0, bottom)].0, [255, 0, 0, 255]);
        assert!(down[(right, bottom / 2)].0[1] > 240);
        let reversed = rasterize(&stops, 180.);
        assert_eq!(reversed[(0, 0)], down[(0, bottom)]);
        let diagonal = rasterize(&stops, 45.);
        assert_eq!(diagonal[(0, 0)], down[(0, 0)]);
        assert_eq!(diagonal[(right, bottom)], down[(0, bottom)]);
        assert_ne!(diagonal[(0, bottom)], diagonal[(right, 0)]);
    }
}
