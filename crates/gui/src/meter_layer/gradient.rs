//! One horizontal color ramp spans the full scale of every channel meter.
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
    let pixels = rasterize(gradient.stops());
    let image = Arc::new(RenderImage::new([Frame::new(pixels)]));
    cx.set_global(MeterTexture {
        gradient,
        image: image.clone(),
    });
    image
}

fn rasterize(stops: &[u32]) -> RgbaImage {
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

    // Use straight BGRA for GPUI's atlas. Color positions stay fixed as the
    // level reveals the ramp. Quiet readings blend more softly into the track.
    const QUIET_STRENGTH: f32 = 0.52;
    const WIDTH: u32 = 257;
    // Repeat the row so linear filtering stays inside our atlas tile at HiDPI.
    const HEIGHT: u32 = 32;
    let row = RgbaImage::from_fn(WIDTH, 1, |x, _| {
        let position = x as f32 / (WIDTH - 1) as f32;
        let index = position * (stops.len() - 1) as f32;
        let left = index as usize;
        let (a, alpha_a) = stops[left];
        let (b, alpha_b) = stops[(left + 1).min(stops.len() - 1)];
        let t = index.fract();
        let rgb = (a + (b - a) * t).to_linear_rgb();
        let byte = |c: f32| (Srgb.gamma(f64::from(c).clamp(0., 1.)) * 255.).round() as u8;
        let strength = QUIET_STRENGTH + (1. - QUIET_STRENGTH) * position;
        let alpha = (alpha_a + (alpha_b - alpha_a) * t) * strength;
        Rgba([byte(rgb.b), byte(rgb.g), byte(rgb.r), alpha.round() as u8])
    });
    RgbaImage::from_fn(WIDTH, HEIGHT, |x, _| row[(x, 0)])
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
    fn stop_order_and_theme_transparency_follow_the_horizontal_scale() {
        let image = rasterize(&[0xffff0000, 0x8000ff00, 0x000000ff]);
        for y in 0..image.height() {
            assert_eq!(image[(0, y)].0, [0, 0, 255, 133]);
            assert_eq!(image[(image.width() / 2, y)].0, [0, 255, 0, 97]);
            assert_eq!(image[(image.width() - 1, y)].0, [255, 0, 0, 0]);
        }
    }

    #[test]
    fn color_strength_increases_toward_peak() {
        let image = rasterize(&[0x88ff0000, 0x880000ff]);
        let pixels = image.rows().next().unwrap().collect::<Vec<_>>();
        assert!(pixels.windows(2).all(|pair| pair[0][3] <= pair[1][3]));
        assert_eq!(pixels[0][3], 71);
        assert_eq!(pixels.last().unwrap()[3], 136);
        // The Oklab midpoint between sRGB red and blue is about #8c53a2.
        for (channel, expected) in pixels[pixels.len() / 2]
            .0
            .into_iter()
            .zip([162, 83, 140, 103])
        {
            assert!(channel.abs_diff(expected) <= 1);
        }
    }
}
